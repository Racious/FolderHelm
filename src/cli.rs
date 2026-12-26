//! 命令列參數。

use std::{ffi::OsString, path::PathBuf};

use crate::paths;

pub const USAGE: &str = "用法：
  folderhelm.exe [資料夾路徑] [--measure]
  folderhelm.exe --demo-100k [--measure]
  folderhelm.exe --probe <隔離樣本資料夾>";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    Folder(PathBuf),
    Demo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// `measure` 為真時，量測完成後印出結果並結束。
    Browse { location: Location, measure: bool },
    /// 平台能力探測，與一般瀏覽分開。
    Probe(PathBuf),
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
    let mut location = None;
    let mut measure = false;
    let mut probe = false;
    for arg in args {
        let next = match arg.to_str() {
            Some("--measure") => {
                measure = true;
                continue;
            }
            Some("--probe") => {
                probe = true;
                continue;
            }
            Some("--demo-100k") => Location::Demo,
            Some(option) if option.starts_with("--") => {
                return Err(format!("不認得的選項：{option}"));
            }
            _ => Location::Folder(paths::parse_input(&arg).map_err(|error| error.to_string())?),
        };
        if location.replace(next).is_some() {
            return Err("一次只能指定一個位置".into());
        }
    }
    match (probe, location) {
        (true, Some(Location::Folder(path))) if !measure => Ok(Launch::Probe(path)),
        (true, _) => Err("--probe 只接受一個隔離樣本資料夾".into()),
        (false, Some(location)) => Ok(Launch::Browse { location, measure }),
        (false, None) => {
            let home = std::env::home_dir().ok_or("找不到使用者資料夾")?;
            Ok(Launch::Browse {
                location: Location::Folder(home),
                measure,
            })
        }
    }
}
