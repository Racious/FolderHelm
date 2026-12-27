//! 隔離驗收專用的探針。**只存在於 `handoff-build.ps1` 產生的副本**，正式原始碼沒有引用這個檔案。
//!
//! 取代三件事：畫面（由要求檔決定動作）、網路（所有連線改到本機迴路）與觀測（每個程序寫下自己的
//! 紀錄）。驗簽、下載寫檔、交接、安裝、核對、重開、領取結果與清理都呼叫正式程式。
//!
//! 只讀寫 `%LOCALAPPDATA%\fha-probe`。資料夾不存在時什麼都不做就結束。

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU16, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures::{StreamExt, executor::block_on};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows::Win32::{
    Foundation::CloseHandle,
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    },
};

use super::{
    Version,
    cleanup::{Cleanup, startup},
    download::Cancellation,
    http::Target,
    integration::{Event, Job, Startup, StopReason, UpdateBackend, WindowsUpdates},
    staging::{self, records},
};

const HANDOFF: &str = "--update-handoff";
/// 每個測試包都以同一版為目標。
const CHOSEN: Version = Version::new(0, 1, 1);
const DOCUMENTS: [&str; 3] = [
    "FolderHelm-update.json",
    "FolderHelm-update.json.sig",
    "FolderHelm-0.1.1-x64.msi",
];
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Windows 檔案時間的最小單位。
const TICK: Duration = Duration::from_nanos(100);
const FILE_READ_ATTRIBUTES: u32 = 0x80;

/// 迴路伺服器的連接埠。0 代表沒有啟動，此時任何連線都會失敗。
static PORT: AtomicU16 = AtomicU16::new(0);
static LOG: OnceLock<PathBuf> = OnceLock::new();

fn home() -> Option<PathBuf> {
    let home = Path::new(&env::var_os("LOCALAPPDATA")?).join("fha-probe");
    home.is_dir().then_some(home)
}

fn note(entry: Value) {
    let Some(path) = LOG.get() else { return };
    let opened = OpenOptions::new().append(true).open(path);
    // 寫不進去時紀錄會不完整，驗收端因此拒收。
    let _ = opened.and_then(|mut file| file.write_all(format!("{entry}\n").as_bytes()));
}

fn now() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// 所有連線都經過 `http::Exchange::open`，在那裡改到本機。正式端點因此收不到任何請求。
pub(super) fn redirect<'a>(target: &Target<'a>) -> Target<'a> {
    Target {
        host: "127.0.0.1",
        port: PORT.load(Ordering::SeqCst),
        path: target.path,
        headers: target.headers,
        secure: false,
        step_timeout: target.step_timeout,
    }
}

/// 程式一開始就呼叫，包括交接程序。
pub fn start(arguments: &[OsString]) {
    let Some(home) = home() else { return };
    let role = if arguments == [HANDOFF] {
        "helper"
    } else {
        "app"
    };
    let time = now();
    let path = home.join(format!(r"events\{time}-{}-{role}.jsonl", process::id()));
    if File::create_new(&path).is_err() || LOG.set(path).is_err() {
        return;
    }
    let exe = env::current_exe().unwrap_or_default();
    let sha256 = fs::read(&exe).map(|bytes| hex(&Sha256::digest(bytes)));
    note(json!({
        "event": "start",
        "role": role,
        "pid": process::id(),
        "parent": parent(),
        "time": time,
        "version": Version::current().to_string(),
        "exe": exe.display().to_string(),
        "sha256": sha256.unwrap_or_default(),
    }));
}

pub fn exit(code: i32) -> ! {
    note(json!({ "event": "exit", "code": code }));
    process::exit(code)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parent() -> u32 {
    // SAFETY: 快照在返回前關閉；entry 的大小已依規定填入。
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return 0;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = 0;
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            if entry.th32ProcessID == process::id() {
                found = entry.th32ParentProcessID;
                break;
            }
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

/// 主程式的動作。只有互動模式會返回，讓正式的畫面接手；其他情況一律結束。
pub fn run() {
    let Some(home) = home() else { process::exit(3) };
    if let Ok(set) = fs::read_to_string(home.join("interactive.txt")) {
        serve(&home, set.trim());
        return;
    }
    // 要求只用一次。更新後重開的程式沒有參數，也找不到要求，因此只會觀測。
    let taken = home.join(format!("taken-{}.txt", process::id()));
    if fs::rename(home.join("request.txt"), &taken).is_err() {
        if home.join("hold.txt").exists() {
            note(json!({ "event": "held" }));
        } else {
            claim();
        }
        exit(0);
    }
    let request = fs::read_to_string(&taken).unwrap_or_default();
    note(json!({ "event": "request", "text": request.trim() }));
    match request.trim().split_once(' ') {
        Some(("update", set)) => {
            serve(&home, set);
            update();
        }
        Some(("leave", set)) => {
            serve(&home, set);
            leave();
        }
        Some(("clean", _)) => {
            clean();
            claim();
        }
        _ => exit(4),
    }
    exit(0);
}

/// 查詢兩次：結果只能出現在第一次。
fn claim() {
    for _ in 0..2 {
        let status = match WindowsUpdates.startup() {
            Startup::Known { edition, finished } => json!({
                "event": "status",
                "edition": format!("{edition:?}"),
                "finished": finished.map(|report| json!({
                    "from": report.from,
                    "to": report.to,
                    "outcome": format!("{:?}", report.outcome),
                    "reopened": report.reopened,
                    "leftover": report.leftover.len(),
                })),
            }),
            other => {
                json!({ "event": "status", "edition": format!("{other:?}"), "finished": null })
            }
        };
        note(status);
    }
}

/// 取代畫面：就緒後立即放行，提交後立即結束。
fn update() {
    let started = Job::start(Arc::new(WindowsUpdates), CHOSEN);
    let Ok((mut job, mut events)) = started else {
        return note(json!({ "event": "error", "text": "無法開始更新" }));
    };
    while let Some(event) = block_on(events.next()) {
        match event {
            Event::Progress(_) | Event::Preparing => {}
            Event::Ready => {
                note(json!({ "event": "ready" }));
                job.proceed();
            }
            Event::Committed => {
                note(json!({ "event": "committed" }));
                exit(0);
            }
            Event::Stopped(stopped) => {
                let reason = match stopped.reason {
                    StopReason::Cancelled => "cancelled".into(),
                    StopReason::Failed(reason) => reason,
                };
                let leftover = stopped.leftover.len();
                return note(json!({ "event": "stopped", "reason": reason, "leftover": leftover }));
            }
        }
    }
}

/// 以正式流程下載並驗證，然後不刪除就結束，如同下載後程式意外結束。
fn leave() {
    match WindowsUpdates.download(CHOSEN, &Cancellation::default(), &mut |_| {}) {
        Ok(package) => {
            std::mem::forget(package);
            note(json!({ "event": "left" }));
        }
        Err(failure) => note(json!({ "event": "stopped", "reason": failure.reason })),
    }
}

/// 依序清理。只有「現在時間」是測試時鐘；檔案時間與系統時間都不更動。
fn clean() {
    let Ok(root) = staging::local_app_data() else {
        return note(json!({ "event": "error", "text": "找不到資料夾" }));
    };
    clean_in(&root, &startup::rehearse, startup::knows_older());
}

type Clean<'a> = &'a dyn Fn(SystemTime, bool) -> Result<Cleanup, String>;

/// `clean` 收到現在時間，以及是否改用雜湊錯誤的舊版指紋。
fn clean_in(root: &Path, clean: Clean, knows_older: bool) {
    let folder = root.join(r"FolderHelm\updates");
    let recorded: Vec<String> = records::load(root)
        .unwrap_or_default()
        .into_iter()
        .map(|record| record.name)
        .filter(|name| folder.join(name).exists())
        .collect();
    let mut times = Vec::new();
    for name in &recorded {
        let opened = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .open(folder.join(name));
        let time = opened.and_then(|file| staging::last_activity(&file));
        let Ok(Some(time)) = time else {
            return note(json!({ "event": "error", "text": "無法讀取檔案時間" }));
        };
        times.push(time);
    }
    let (Some(&oldest), Some(&newest)) = (times.iter().min(), times.iter().max()) else {
        return note(json!({ "event": "error", "text": "沒有可以清理的檔案" }));
    };
    let expired = newest + DAY + TICK;
    let pass = |name: &str, clock: &str, time: SystemTime, wrong: bool, hold: bool| {
        // 以唯讀開著檔案，如同其他程式正在使用。
        let open = |name: &String| File::open(folder.join(name)).ok();
        let held: Vec<_> = recorded.iter().filter(|_| hold).map(open).collect();
        let before = sizes(&folder);
        let result = clean(time, wrong);
        drop(held);
        note(describe(
            name,
            clock,
            &recorded,
            &before,
            &sizes(&folder),
            result,
        ));
    };
    pass("fresh", "real", SystemTime::now(), false, false);
    // 最早的檔案剛好 24 小時，其他都不到。
    pass("boundary", "test", oldest + DAY, false, false);
    pass("in-use", "test", expired, false, true);
    if knows_older {
        // 套件不靠指紋證明，因此同時開著，只看舊版副本的結果。
        pass("wrong-fingerprint", "test", expired, true, true);
    }
    pass("expired", "test", expired, false, false);
    pass("again", "test", expired, false, false);
}

fn sizes(folder: &Path) -> BTreeMap<String, u64> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|entry| {
            let size = entry.metadata().map_or(0, |details| details.len());
            (entry.file_name().to_string_lossy().into_owned(), size)
        })
        .collect()
}

/// 只輸出種類，不輸出檔名。
fn describe(
    pass: &str,
    clock: &str,
    recorded: &[String],
    before: &BTreeMap<String, u64>,
    after: &BTreeMap<String, u64>,
    result: Result<Cleanup, String>,
) -> Value {
    let summary = match result {
        Ok(Cleanup::Finished(summary)) => summary,
        other => {
            return json!({ "event": "pass", "pass": pass, "clock": clock, "error": format!("{other:?}") });
        }
    };
    let mut items = Vec::new();
    let mut add = |name: String, result: &str, reason: String| {
        items.push(json!({
            "kind": kind(&name),
            "recorded": recorded.contains(&name),
            // 清理時才建立的鎖沒有清理前的大小，是 null。
            "bytes": before.get(&name),
            "result": result,
            "reason": reason,
            "remains": after.contains_key(&name),
        }));
    };
    for name in summary.deleted {
        add(name.to_string_lossy().into(), "deleted", String::new());
    }
    for (name, reason) in summary.kept {
        add(name.to_string_lossy().into(), "kept", format!("{reason:?}"));
    }
    for (name, reason) in summary.failed {
        add(name.to_string_lossy().into(), "failed", reason);
    }
    json!({
        "event": "pass",
        "pass": pass,
        "clock": clock,
        "error": "",
        "deleted_bytes": summary.deleted_bytes,
        "before": { "count": before.len(), "bytes": before.values().sum::<u64>() },
        "after": { "count": after.len(), "bytes": after.values().sum::<u64>() },
        "items": items,
    })
}

fn kind(name: &str) -> &'static str {
    match name {
        "install-result.json" => "result",
        _ if name.starts_with("FolderHelm-updater-") => "updater",
        _ if name.ends_with(".msi") => "package",
        _ => "other",
    }
}

/// 只聽本機迴路，只提供指定測資中的三個檔案與固定的版本資訊。
fn serve(home: &Path, set: &str) {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte == b'-';
    if set.is_empty() || !set.bytes().all(plain) {
        exit(5);
    }
    let origin = home.join("origin");
    let folder = origin.join(set);
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        exit(6)
    };
    let Ok(address) = listener.local_addr() else {
        exit(6)
    };
    PORT.store(address.port(), Ordering::SeqCst);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(stream, &origin, &folder);
        }
    });
}

fn answer(mut stream: TcpStream, origin: &Path, folder: &Path) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") && request.len() < 16 * 1024 {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        request.push(byte[0]);
    }
    let request = String::from_utf8_lossy(&request);
    let path = request.split(' ').nth(1).unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    let file = if DOCUMENTS.contains(&name) {
        Some(folder.join(name))
    } else {
        (name == "latest").then(|| origin.join("releases.json"))
    };
    note(json!({ "event": "web", "name": name }));
    match file.and_then(|file| fs::read(file).ok()) {
        Some(body) => {
            let length = body.len();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            )?;
            stream.write_all(&body)
        }
        None => stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::http::Exchange;

    /// 專案 target 內自建的資料夾，結束時移除。
    struct Home(PathBuf);

    impl Home {
        fn new() -> Self {
            let name = format!("probe-{}-{}", process::id(), now());
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join(name);
            fs::create_dir_all(path.join(r"origin\good")).unwrap();
            Self(path)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn get(path: &str) -> (u16, Vec<u8>) {
        // 刻意寫成正式端點：能收到迴路的內容，就證明沒有連往外部。
        let mut exchange = Exchange::open(&Target {
            host: "github.com",
            port: 443,
            path,
            headers: "Accept: application/octet-stream\r\n",
            secure: true,
            step_timeout: Duration::from_secs(5),
        })
        .unwrap_or_else(|error| panic!("{error}"));
        let mut body = vec![0; 100];
        let length = exchange.read(&mut body).unwrap();
        body.truncate(length);
        (exchange.status, body)
    }

    #[test]
    fn probe_serves_only_the_chosen_set_over_loopback() {
        let home = Home::new();
        fs::write(home.0.join(r"origin\good\FolderHelm-update.json"), "清單").unwrap();
        fs::write(home.0.join(r"origin\releases.json"), "{}").unwrap();
        fs::write(home.0.join(r"origin\good\other.txt"), "其他").unwrap();
        serve(&home.0, "good");
        assert_eq!(get("/a/b/FolderHelm-update.json"), (200, "清單".into()));
        assert_eq!(get("/repos/x/releases/latest"), (200, "{}".into()));
        for missing in [
            "/other.txt",
            "/FolderHelm-0.1.1-x64.msi",
            "/..%5creleases.json",
        ] {
            assert_eq!(get(missing).0, 404, "{missing}");
        }
    }

    #[test]
    fn probe_cleanup_follows_the_product_rules() {
        use crate::update::cleanup::startup::tests as product;
        product::probe_area(|root, clean| {
            let log = Home::new();
            let path = log.0.join("log.jsonl");
            File::create_new(&path).unwrap();
            LOG.set(path.clone()).unwrap();
            clean_in(root, clean, true);
            let text = fs::read_to_string(path).unwrap();
            println!("{text}");
            let passes: Vec<Value> = text
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            for pass in &passes {
                let items = pass["items"].as_array().unwrap();
                let created = items.iter().filter(|item| item["bytes"].is_null()).count();
                assert_eq!(pass["before"]["count"], items.len() - created);
            }
            let seen = |pass: usize| {
                let items = passes[pass]["items"].as_array().unwrap().iter();
                let mut seen: Vec<_> = items
                    .filter(|item| item["recorded"] == true)
                    .map(|item| format!("{}:{}", item["kind"], item["reason"]).replace('"', ""))
                    .collect();
                seen.sort();
                seen.join(" ")
            };
            let names: Vec<_> = passes.iter().map(|pass| &pass["pass"]).collect();
            let expected = [
                "fresh",
                "boundary",
                "in-use",
                "wrong-fingerprint",
                "expired",
                "again",
            ];
            assert_eq!(names, expected);
            assert_eq!(seen(0), "package:Recent updater:Recent");
            assert_eq!(seen(1), "package:Recent updater:Recent");
            assert_eq!(seen(2), "package:InUse updater:InUse");
            assert_eq!(seen(3), "package:InUse updater:NoEvidence");
            assert_eq!(seen(4), "package: updater:");
            assert_eq!(seen(5), "");
        });
    }
}
