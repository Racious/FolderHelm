//! 把程式圖示編進 Windows 執行檔。使用 Windows SDK 的 `rc.exe`，GPUI 的正式建置也需要同一套 SDK。

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const SCRIPT: &str = "assets/icon/FolderHelm.rc";
const ICON: &str = "assets/icon/FolderHelm.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={SCRIPT}");
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-env-changed=RC");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("FolderHelm.res");
    let compiler = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(resource_compiler)
        .expect("找不到 Windows SDK 的 rc.exe；請安裝 Windows SDK，或以環境變數 RC 指定");
    let folder = Path::new(SCRIPT).parent().unwrap();
    let status = Command::new(&compiler)
        .arg("/nologo")
        .arg("/fo")
        .arg(&output)
        .arg(Path::new(SCRIPT).file_name().unwrap())
        .current_dir(folder)
        .status()
        .unwrap_or_else(|error| panic!("無法執行 {}：{error}", compiler.display()));
    assert!(status.success(), "無法編譯 {SCRIPT}：{status}");
    // 只有主程式需要圖示，測試與程式庫不連結。
    println!("cargo:rustc-link-arg-bins={}", output.display());
}

/// 已安裝的 SDK 中版本最新的 `rc.exe`。
fn resource_compiler() -> Option<PathBuf> {
    let host = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    fs::read_dir(kits_root()?.join("bin"))
        .ok()?
        .filter_map(|entry| {
            let folder = entry.ok()?.path();
            let version: Vec<u32> = folder
                .file_name()?
                .to_str()?
                .split('.')
                .map(|part| part.parse().ok())
                .collect::<Option<_>>()?;
            let program = folder.join(host).join("rc.exe");
            program.is_file().then_some((version, program))
        })
        .max()
        .map(|(_, program)| program)
}

/// SDK 的安裝位置：以登錄檔為準，沒有登錄時使用預設位置。
fn kits_root() -> Option<PathBuf> {
    let registered = Command::new("reg.exe")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots",
            "/v",
            "KitsRoot10",
            "/reg:32",
        ])
        .output()
        .ok()
        .and_then(|output| {
            let text = String::from_utf8(output.stdout).ok()?;
            let path = PathBuf::from(text.split_once("REG_SZ")?.1.trim());
            path.is_dir().then_some(path)
        });
    registered
        .or_else(|| Some(PathBuf::from(env::var_os("ProgramFiles(x86)")?).join(r"Windows Kits\10")))
}
