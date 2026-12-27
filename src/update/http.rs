//! 以 Windows 內建的 WinHTTP 傳輸資料，供查詢發行資料與下載附件共用。憑證驗證與代理伺服器沿用系統設定。

use std::{
    ffi::c_void,
    time::{Duration, Instant},
};

use windows::{
    Win32::Networking::WinHttp::*,
    core::{Error, HSTRING, PCWSTR, w},
};

use super::{CHECK_TIMEOUT, CheckError, ReleaseSource, Response};

/// 發行資料含附件清單，一般不到 100 KB。
const MAX_BODY: usize = 1024 * 1024;
/// 各連線階段的上限。WinHTTP 的計時約以 4 秒為單位，只用來避免背景工作無限等待；
/// 使用者看到的整體上限由呼叫端以 `CHECK_TIMEOUT` 控制。
const STEP_TIMEOUT: Duration = Duration::from_secs(5);
const API_HEADERS: &str =
    "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
/// 轉址目的地的長度上限。GitHub 帶簽名的網址約一千字元。
const MAX_LOCATION: usize = 8 * 1024;

/// 固定查詢官方專案的最新正式發行。沒有可覆寫網址的入口。
pub struct GitHubReleases;

impl ReleaseSource for GitHubReleases {
    fn latest(&self) -> Result<Response, CheckError> {
        let target = Target {
            host: "api.github.com",
            port: 443,
            path: "/repos/Racious/FolderHelm/releases/latest",
            headers: API_HEADERS,
            secure: true,
            step_timeout: STEP_TIMEOUT,
        };
        get(&target, CHECK_TIMEOUT)
    }
}

pub(super) struct Target<'a> {
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
    /// 每行以 CRLF 結尾。
    pub headers: &'a str,
    /// 只有迴路測試會關閉。
    pub secure: bool,
    pub step_timeout: Duration,
}

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, CheckError> {
        if raw.is_null() {
            return Err(Error::from_win32().into());
        }
        Ok(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: 由 WinHTTP 建立且只在此關閉一次。
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

impl From<Error> for CheckError {
    fn from(error: Error) -> Self {
        match error.code().0 as u32 & 0xFFFF {
            ERROR_WINHTTP_TIMEOUT => Self::Timeout,
            ERROR_WINHTTP_SECURE_FAILURE => Self::InsecureConnection,
            _ => Self::Offline,
        }
    }
}

/// 已收到回應標頭的一次請求。一律不跟隨轉址，由呼叫端決定是否另發請求。
pub(super) struct Exchange {
    // 欄位依宣告順序關閉，必須由內而外。
    request: Handle,
    _connection: Handle,
    _session: Handle,
    pub status: u16,
}

impl Exchange {
    pub fn open(target: &Target) -> Result<Self, CheckError> {
        let agent = HSTRING::from(concat!("FolderHelm/", env!("CARGO_PKG_VERSION")));
        let host = HSTRING::from(target.host);
        let path = HSTRING::from(target.path);
        let headers: Vec<u16> = target.headers.encode_utf16().collect();
        let (access, flags) = if target.secure {
            (WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE)
        } else {
            (WINHTTP_ACCESS_TYPE_NO_PROXY, Default::default())
        };
        let step = target.step_timeout.as_millis() as i32;
        // 不跟隨轉址，不收送 Cookie，也不回應任何登入要求。
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;

        // SAFETY: 字串與緩衝區在各次呼叫期間都存活；控制代碼由 Handle 依相反順序關閉。
        unsafe {
            let session = Handle::new(WinHttpOpen(
                &agent,
                access,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, step, step, step, step)?;
            // 等待回應標頭另有獨立的上限，預設為 90 秒。
            WinHttpSetOption(
                Some(session.0),
                WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT,
                Some(&step.to_ne_bytes()),
            )?;
            let connection = Handle::new(WinHttpConnect(session.0, &host, target.port, 0))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &path,
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            ))?;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&disabled.to_ne_bytes()),
            )?;
            WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

            let mut status = 0u32;
            let mut size = size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status).cast()),
                &mut size,
                std::ptr::null_mut(),
            )?;
            Ok(Self {
                request,
                _connection: connection,
                _session: session,
                status: u16::try_from(status).map_err(|_| CheckError::Malformed)?,
            })
        }
    }

    /// 轉址目的地。沒有、過長或不是有效文字時為 `None`。
    pub fn location(&self) -> Option<String> {
        self.header(WINHTTP_QUERY_LOCATION)
    }

    /// 伺服器宣告的長度，只能用來提早拒絕，不可當成實際長度。
    pub fn content_length(&self) -> Option<u64> {
        self.header(WINHTTP_QUERY_CONTENT_LENGTH)?.parse().ok()
    }

    fn header(&self, name: u32) -> Option<String> {
        let mut buffer = vec![0u16; MAX_LOCATION];
        let mut size = (buffer.len() * size_of::<u16>()) as u32;
        // SAFETY: size 是緩衝區的位元組數；內容放不下時回傳錯誤，不會寫超過。
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                name,
                PCWSTR::null(),
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        String::from_utf16(buffer.get(..size as usize / size_of::<u16>())?).ok()
    }

    /// 讀取已到達的內容，結束時回傳 0。
    ///
    /// 先問有多少資料再讀；直接要求填滿緩衝區會一直等到湊足，慢速連線就無法逾時或取消。
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<usize, CheckError> {
        let mut available = 0u32;
        let mut read = 0u32;
        // SAFETY: 要求的長度不超過緩衝區；輸出參數在呼叫期間存活。
        unsafe {
            WinHttpQueryDataAvailable(self.request.0, &mut available)?;
            let wanted = (available as usize).min(buffer.len());
            if wanted > 0 {
                WinHttpReadData(
                    self.request.0,
                    buffer.as_mut_ptr().cast(),
                    wanted as u32,
                    &mut read,
                )?;
            }
        }
        Ok(read as usize)
    }
}

fn get(target: &Target, time_limit: Duration) -> Result<Response, CheckError> {
    let deadline = Instant::now() + time_limit;
    // 等待返回後先看期限，才採用結果；逾時後才到的狀態、內容或結尾都不算成功。
    let in_time = || match Instant::now() < deadline {
        true => Ok(()),
        false => Err(CheckError::Timeout),
    };
    let exchange = Exchange::open(target);
    in_time()?;
    let mut exchange = exchange?;
    let mut body = Vec::new();
    // 只有成功的回應才需要內容。
    while exchange.status == 200 {
        let mut chunk = [0u8; 16 * 1024];
        let read = exchange.read(&mut chunk);
        in_time()?;
        let read = read?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
        if body.len() > MAX_BODY {
            return Err(CheckError::TooLarge);
        }
    }
    Ok(Response {
        status: exchange.status,
        body,
    })
}

/// 只連線到本機迴路位址上的臨時伺服器。
#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread::JoinHandle,
    };

    use super::*;

    /// 回應一次後結束，並交回收到的請求。
    fn serve(reply: Vec<u8>, hold: Duration) -> (u16, JoinHandle<String>) {
        serve_parts(Vec::new(), hold, reply)
    }

    /// 先送出 `first`，隔 `hold` 之後送出 `rest` 並關閉連線。
    fn serve_parts(first: Vec<u8>, hold: Duration, rest: Vec<u8>) -> (u16, JoinHandle<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0u8];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            // 用戶端可能已因大小或逾時而離開。
            let _ = stream.write_all(&first);
            std::thread::sleep(hold);
            let _ = stream.write_all(&rest);
            String::from_utf8(request).unwrap()
        });
        (port, server)
    }

    fn fetch(port: u16, step_timeout: Duration) -> Result<Response, CheckError> {
        fetch_within(port, step_timeout, CHECK_TIMEOUT)
    }

    fn fetch_within(
        port: u16,
        step_timeout: Duration,
        time_limit: Duration,
    ) -> Result<Response, CheckError> {
        let target = Target {
            host: "127.0.0.1",
            port,
            path: "/latest",
            headers: API_HEADERS,
            secure: false,
            step_timeout,
        };
        get(&target, time_limit)
    }

    /// 每次等待都在單次上限內，因此只有總期限能擋下。
    #[test]
    fn responses_completed_after_the_total_limit_are_rejected() {
        let head = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        let whole = [&head[..], b"{}"].concat();
        let missing = b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let late = Duration::from_millis(1350);
        for (name, first, rest) in [
            ("晚到的結尾", whole.clone(), Vec::new()),
            ("晚到的內容", head, b"{}".to_vec()),
            ("晚到的狀態", Vec::new(), missing.to_vec()),
        ] {
            let (port, server) = serve_parts(first, late, rest);
            let result = fetch_within(port, STEP_TIMEOUT, Duration::from_millis(700));
            assert_eq!(result.unwrap_err(), CheckError::Timeout, "{name}");
            server.join().unwrap();
        }

        let (port, server) = serve_parts(whole, Duration::from_millis(300), Vec::new());
        assert_eq!(fetch(port, STEP_TIMEOUT).unwrap().body, b"{}");
        server.join().unwrap();
    }

    #[test]
    fn sends_only_the_expected_headers_and_reads_the_body() {
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        let (port, server) = serve(reply.to_vec(), Duration::ZERO);
        let response = fetch(port, STEP_TIMEOUT).unwrap();
        assert_eq!(
            (response.status, response.body.as_slice()),
            (200, &b"{}"[..])
        );

        let request = server.join().unwrap();
        let mut lines: Vec<_> = request.trim_end().split("\r\n").map(String::from).collect();
        assert_eq!(lines.remove(0), "GET /latest HTTP/1.1");
        lines.sort();
        assert_eq!(
            lines,
            [
                "Accept: application/vnd.github+json".to_string(),
                "Connection: Keep-Alive".into(),
                format!("Host: 127.0.0.1:{port}"),
                format!("User-Agent: FolderHelm/{}", env!("CARGO_PKG_VERSION")),
                "X-GitHub-Api-Version: 2022-11-28".into(),
            ]
        );
    }

    #[test]
    fn does_not_follow_redirects() {
        // 目的地是另一個迴路伺服器；若被跟隨就會收到連線。
        let trap = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        trap.set_nonblocking(true).unwrap();
        let to = trap.local_addr().unwrap();
        let reply = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{to}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (port, server) = serve(reply.into_bytes(), Duration::ZERO);
        assert_eq!(fetch(port, STEP_TIMEOUT).unwrap().status, 302);
        server.join().unwrap();
        assert!(trap.accept().is_err(), "跟隨了轉址");
    }

    #[test]
    fn stops_at_the_size_limit() {
        let mut reply = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        reply.resize(reply.len() + MAX_BODY + 1, b' ');
        let (port, server) = serve(reply, Duration::ZERO);
        assert_eq!(fetch(port, STEP_TIMEOUT).unwrap_err(), CheckError::TooLarge);
        server.join().unwrap();
    }

    #[test]
    fn reports_timeouts_and_refused_connections() {
        // 不等伺服器執行緒結束；它會在測試程式離開時一併結束。
        let (port, _) = serve(Vec::new(), Duration::from_secs(30));
        let started = Instant::now();
        assert_eq!(
            fetch(port, Duration::from_millis(500)).unwrap_err(),
            CheckError::Timeout
        );
        let elapsed = started.elapsed();
        assert!(elapsed < CHECK_TIMEOUT, "等了 {elapsed:?}");

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert_eq!(fetch(port, STEP_TIMEOUT).unwrap_err(), CheckError::Offline);
    }
}
