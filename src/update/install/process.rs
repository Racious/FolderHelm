//! 程序、管線與控制代碼的 Windows 呼叫。

use std::{
    ffi::{OsStr, OsString, c_void},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{
            DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HANDLE_FLAG_INHERIT,
            SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_TYPE_PIPE, FILE_WRITE_DATA, GetFileType,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Pipes::{CreatePipe, PeekNamedPipe},
            SystemInformation::GetSystemDirectoryW,
            Threading::{
                CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, GetProcessId,
                InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
                STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
                WaitForSingleObject,
            },
        },
    },
    core::{HSTRING, PWSTR},
};

use crate::update::staging::is_in_use;

const PATH_BUFFER: usize = 32_768;
/// 足以一次放下整份交接內容，寫入時不必等對方讀取。
const PIPE_BUFFER: u32 = 256 * 1024;
const MAX_MESSAGE: usize = 128 * 1024;
const POLL: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub struct Process(OwnedHandle);

impl Process {
    /// 接手一個控制代碼；不是程序時失敗。
    pub fn from_handle(handle: OwnedHandle) -> io::Result<Self> {
        let process = Self(handle);
        match process.id() {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(process),
        }
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub fn id(&self) -> u32 {
        // SAFETY: 控制代碼在 self 存活期間有效；不是程序時回傳 0。
        unsafe { GetProcessId(self.raw()) }
    }

    /// 最多等候 `limit`，回傳程序是否已結束。
    pub fn has_exited(&self, limit: Duration) -> io::Result<bool> {
        // u32::MAX 代表無限等待，因此取較小的值。
        let limit = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: 控制代碼在 self 存活期間有效。
        match unsafe { WaitForSingleObject(self.raw(), limit) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// 等到結束並取得退出碼。
    pub fn wait(&self) -> io::Result<u32> {
        while !self.has_exited(Duration::from_secs(60))? {}
        let mut code = 0;
        // SAFETY: 控制代碼在 self 存活期間有效；輸出參數在呼叫期間存活。
        unsafe { GetExitCodeProcess(self.raw(), &mut code)? };
        Ok(code)
    }

    /// 執行檔的完整路徑。
    pub fn image(&self) -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; PATH_BUFFER];
        let mut length = PATH_BUFFER as u32;
        // SAFETY: length 是緩衝區的實際長度；控制代碼在 self 存活期間有效。
        unsafe {
            QueryFullProcessImageNameW(
                self.raw(),
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut length,
            )?;
        }
        Ok(OsString::from_wide(&buffer[..length as usize]).into())
    }
}

/// 目前程序，供測試把控制代碼交給自己。
#[cfg(test)]
pub fn current() -> io::Result<Process> {
    // SAFETY: 傳回的是固定的虛擬代碼，不需關閉；複本由傳回值擁有。
    let copy = unsafe {
        let current = GetCurrentProcess();
        OwnedHandle::from_raw_handle(duplicate(current, current, None, false)?.0)
    };
    Process::from_handle(copy)
}

/// 直接把控制代碼複製到 `target`，回傳它在對方程序中的值。
///
/// 不使用可繼承的控制代碼：主程式若同時啟動其他程式，會讓無關的程序一起握有檔案鎖。
pub fn give(target: &Process, handle: BorrowedHandle) -> io::Result<u64> {
    // SAFETY: 兩個控制代碼在呼叫期間都有效；複本屬於對方，隨對方結束而關閉。
    let copy = unsafe { duplicate(HANDLE(handle.as_raw_handle()), target.raw(), None, false)? };
    Ok(copy.0 as u64)
}

/// 讓 `target` 能等待目前程序結束並查詢執行檔，沒有其他權限。
pub fn give_self(target: &Process) -> io::Result<u64> {
    let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: 同上；來源是目前程序的虛擬代碼。
    let copy = unsafe { duplicate(GetCurrentProcess(), target.raw(), Some(access.0), false)? };
    Ok(copy.0 as u64)
}

/// # Safety
///
/// `source` 與 `target` 在呼叫期間必須有效。
unsafe fn duplicate(
    source: HANDLE,
    target: HANDLE,
    access: Option<u32>,
    inherit: bool,
) -> io::Result<HANDLE> {
    let mut copy = HANDLE::default();
    let options = match access {
        Some(_) => Default::default(),
        None => DUPLICATE_SAME_ACCESS,
    };
    // SAFETY: 由呼叫端保證控制代碼有效；輸出參數在呼叫期間存活。
    unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            source,
            target,
            &mut copy,
            access.unwrap_or_default(),
            inherit,
            options,
        )?;
    }
    Ok(copy)
}

/// 接收主程式放進來的控制代碼，並確保不會往下繼承。
///
/// 數值來自對方，不可信：無效時失敗，指到別的東西時由後續的身分檢查拒絕。
pub fn receive(numbers: [u64; 4]) -> io::Result<[OwnedHandle; 4]> {
    let distinct = (1..numbers.len()).all(|at| !numbers[..at].contains(&numbers[at]));
    let real = numbers
        .iter()
        .all(|&number| i64::try_from(number).is_ok_and(|n| n > 0));
    if !distinct || !real {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for number in numbers {
        // SAFETY: 無效的控制代碼只會使呼叫失敗。
        unsafe {
            SetHandleInformation(
                HANDLE(number as _),
                HANDLE_FLAG_INHERIT.0,
                Default::default(),
            )?;
        }
    }
    // SAFETY: 已確認四個不同且有效的控制代碼；放進來的代碼只由這裡擁有。
    Ok(numbers.map(|number| unsafe { OwnedHandle::from_raw_handle(number as _) }))
}

/// 啟動程式。只有 `input` 會被繼承，並成為子程序的標準輸入。
pub fn spawn(app: &Path, arguments: &OsStr, input: Option<&File>) -> io::Result<Process> {
    let mut command = vec![u16::from(b'"')];
    command.extend(app.as_os_str().encode_wide());
    command.push(u16::from(b'"'));
    if !arguments.is_empty() {
        command.push(u16::from(b' '));
        command.extend(arguments.encode_wide());
    }
    command.push(0);

    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    let input = match input {
        // SAFETY: 來源在呼叫期間有效；可繼承的複本由傳回值擁有，啟動後立即關閉。
        Some(input) => Some(unsafe {
            let source = HANDLE(input.as_raw_handle());
            let copy = duplicate(source, GetCurrentProcess(), None, true)?;
            OwnedHandle::from_raw_handle(copy.0)
        }),
        None => None,
    };
    let handles = input.as_ref().map(|input| [HANDLE(input.as_raw_handle())]);
    let list = match &handles {
        Some(handles) => {
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = handles[0];
            Some(HandleList::new(handles)?)
        }
        None => None,
    };
    if let Some(list) = &list {
        startup.lpAttributeList = list.pointer();
    }

    let app = HSTRING::from(app);
    // 不使用目前資料夾，避免占住使用者的資料夾。
    let folder = HSTRING::from(system_folder()?.as_path());
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: 所有字串以 NUL 結尾，屬性清單與控制代碼在呼叫期間存活；
    // 傳回的兩個控制代碼各由一個 OwnedHandle 擁有。
    unsafe {
        CreateProcessW(
            &app,
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            handles.is_some(),
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
            None,
            &folder,
            &startup.StartupInfo,
            &mut started,
        )?;
        drop(OwnedHandle::from_raw_handle(started.hThread.0));
        Ok(Process(OwnedHandle::from_raw_handle(started.hProcess.0)))
    }
}

/// 限制子程序只能繼承指定的控制代碼。
struct HandleList<'a> {
    // 以 usize 配置，確保對齊。
    buffer: Vec<usize>,
    _handles: &'a [HANDLE],
}

impl<'a> HandleList<'a> {
    fn new(handles: &'a [HANDLE]) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: 第一次呼叫只查詢所需大小，依規定會回報空間不足；之後的緩衝區足夠大。
        // handles 的生命週期由傳回值保留。
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
            let buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
            let list = Self {
                buffer,
                _handles: handles,
            };
            InitializeProcThreadAttributeList(Some(list.pointer()), 1, None, &mut size)?;
            UpdateProcThreadAttribute(
                list.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(handles.as_ptr().cast()),
                size_of_val(handles),
                None,
                None,
            )?;
            Ok(list)
        }
    }

    fn pointer(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.buffer.as_ptr() as *mut c_void)
    }
}

impl Drop for HandleList<'_> {
    fn drop(&mut self) {
        // SAFETY: 緩衝區是已初始化的清單，或全為零而沒有內容可釋放。
        unsafe { DeleteProcThreadAttributeList(self.pointer()) };
    }
}

/// 建立匿名管線，回傳讀取端與寫入端。
pub fn pipe() -> io::Result<(File, File)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: 成功時兩個控制代碼各由一個 File 擁有。
    unsafe {
        CreatePipe(&mut read, &mut write, None, PIPE_BUFFER)?;
        Ok((
            File::from_raw_handle(read.0),
            File::from_raw_handle(write.0),
        ))
    }
}

pub fn is_pipe(file: &File) -> bool {
    // SAFETY: 控制代碼在 file 存活期間有效。
    unsafe { GetFileType(HANDLE(file.as_raw_handle())) == FILE_TYPE_PIPE }
}

pub fn send(pipe: &mut File, message: &[u8]) -> io::Result<()> {
    let mut frame = (message.len() as u32).to_le_bytes().to_vec();
    frame.extend_from_slice(message);
    pipe.write_all(&frame)
}

/// 訊息的來源。正式流程只有管線；獨立出來，測試才能控制讀取之間經過的時間。
pub trait Incoming: Read {
    /// 不必等待就能讀取的位元組數；對方已關閉且沒有內容時失敗。
    fn available(&mut self) -> io::Result<usize>;

    fn now(&self) -> Instant {
        Instant::now()
    }
}

impl Incoming for File {
    fn available(&mut self) -> io::Result<usize> {
        let mut available = 0;
        let pipe = HANDLE(self.as_raw_handle());
        // SAFETY: 控制代碼在 self 存活期間有效；輸出參數在呼叫期間存活。
        unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut available), None)? };
        Ok(available as usize)
    }
}

/// 距離期限的時間；已到期則為逾時錯誤。
fn time_left(pipe: &impl Incoming, deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(pipe.now());
    match left.is_zero() {
        true => Err(io::ErrorKind::TimedOut.into()),
        false => Ok(left),
    }
}

/// 讀取一則訊息。對方關閉管線或超過期限時失敗，不會一直等待。
///
/// 長度與內容共用同一個期限；到期後才讀完的內容即使早已送達也不採用。
pub fn read(pipe: &mut impl Incoming, limit: Duration) -> io::Result<Vec<u8>> {
    let deadline = pipe.now() + limit;
    let mut length = [0; 4];
    fill(pipe, &mut length, deadline)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut message = vec![0; length];
    fill(pipe, &mut message, deadline)?;
    time_left(pipe, deadline)?;
    Ok(message)
}

fn fill(pipe: &mut impl Incoming, mut buffer: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !buffer.is_empty() {
        let available = pipe.available()?;
        // 等待後才到的內容也不能超過期限。
        let left = time_left(pipe, deadline)?;
        if available == 0 {
            std::thread::sleep(POLL.min(left));
            continue;
        }
        let wanted = buffer.len().min(available);
        let count = pipe.read(&mut buffer[..wanted])?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // 查詢與讀取之間也可能耽擱，因此讀完後再核對一次。
        time_left(pipe, deadline)?;
        buffer = &mut buffer[count..];
    }
    Ok(())
}

/// 管線中是否有還沒讀取的內容；對方關閉之後仍然看得到。
pub fn has_message(pipe: &File) -> bool {
    let mut available = 0;
    let pipe = HANDLE(pipe.as_raw_handle());
    // SAFETY: 控制代碼在呼叫期間有效；輸出參數在呼叫期間存活。
    let peeked = unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut available), None) };
    peeked.is_ok() && available > 0
}

/// 對方是否仍開著管線。還有內容沒讀取時一律為是，須先以 [`has_message`] 確認。
pub fn is_open(pipe: &File) -> bool {
    // SAFETY: 控制代碼在 pipe 存活期間有效；不取出任何內容。
    unsafe { PeekNamedPipe(HANDLE(pipe.as_raw_handle()), None, 0, None, None, None) }.is_ok()
}

/// 反覆檢查直到成立，回傳是否在期限內成立；到期後才成立的不算。
///
/// `check` 收到這次最多可以等待的時間，可以自行等待，也可以立即返回。
pub fn wait_until<E>(
    limit: Duration,
    mut check: impl FnMut(Duration) -> Result<bool, E>,
) -> Result<bool, E> {
    let deadline = Instant::now() + limit;
    let left = || deadline.saturating_duration_since(Instant::now());
    loop {
        let started = Instant::now();
        let slice = left().min(POLL);
        let done = check(slice)?;
        // 檢查本身也需要時間，因此返回後才核對期限。
        if left().is_zero() {
            return Ok(false);
        }
        if done {
            return Ok(true);
        }
        std::thread::sleep(slice.saturating_sub(started.elapsed()).min(left()));
    }
}

/// 除了 `except`，是否還有程序正在執行 `image`。只查詢，不影響其他程序。
pub fn others_running(image: &Path, except: &[u32]) -> io::Result<bool> {
    // SAFETY: 快照控制代碼由 OwnedHandle 關閉；entry 的大小已依規定填入。
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let _owner = OwnedHandle::from_raw_handle(snapshot.0);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            let id = entry.th32ProcessID;
            // 其他使用者的程序無法查詢，也不會執行只裝給這位使用者的程式。
            let open = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id);
            if let (false, Ok(handle)) = (except.contains(&id), open) {
                let process = Process(OwnedHandle::from_raw_handle(handle.0));
                let same = |path: PathBuf| path.as_os_str().eq_ignore_ascii_case(image);
                if process.image().is_ok_and(same) {
                    return Ok(true);
                }
            }
            next = Process32NextW(snapshot, &mut entry);
        }
    }
    Ok(false)
}

/// 檔案是否仍被占用而不能更新。以寫入權開啟後立即關閉，不更動內容。
pub fn in_use(path: &Path) -> io::Result<bool> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let opened = OpenOptions::new()
        .access_mode(FILE_WRITE_DATA.0)
        .share_mode(share.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path);
    match opened {
        Ok(_) => Ok(false),
        Err(error) if is_in_use(&error) => Ok(true),
        Err(error) => Err(error),
    }
}

/// 以唯讀鎖定開啟現有檔案；其他程式仍可讀取與執行。
pub fn open_locked(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

/// 標準輸入。沒有或不是管線時為 `None`。
pub fn input_pipe() -> Option<File> {
    let input = io::stdin().as_handle().try_clone_to_owned().ok()?;
    Some(File::from(input)).filter(is_pipe)
}

/// Windows 的系統資料夾，由系統回報，不看環境變數。
pub fn system_folder() -> io::Result<PathBuf> {
    let mut buffer = vec![0u16; PATH_BUFFER];
    // SAFETY: 緩衝區長度由 slice 帶入。
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(OsString::from_wide(&buffer[..length]).into())
}
