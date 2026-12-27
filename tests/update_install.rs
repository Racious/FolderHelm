//! 以真正的執行檔確認：交接入口在更新尚未開放時，不論收到什麼都立即結束。

use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn run(arguments: &[&str], input: Option<&[u8]>) -> Option<i32> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_folderhelm"))
        .args(arguments)
        .stdin(match input {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // 保持管線開啟，確認程式不是因為讀到結尾才離開。
    let mut pipe = child.stdin.take();
    if let (Some(pipe), Some(input)) = (&mut pipe, input) {
        let _ = pipe.write_all(input);
    }
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        if started.elapsed() > Duration::from_secs(30) {
            // 只結束本測試啟動的程式。
            child.kill().unwrap();
            panic!("程式沒有結束");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn handoff_entry_grants_nothing_without_a_trusted_key() {
    assert_eq!(run(&["--update-handoff"], None), Some(1));
    assert_eq!(run(&["--update-handoff"], Some(b"\x02\0\0\0{}")), Some(1));
    assert_eq!(run(&["--update-handoff"], Some(b"")), Some(1));
    // 多出的參數不會進入交接，由一般的參數檢查拒絕。
    let extra = ["--update-handoff", r"C:\evil.msi"];
    assert_eq!(run(&extra, None), Some(2));
}
