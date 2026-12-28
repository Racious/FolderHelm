//! 只記錄已放行的目標版本。此檔不會觸發安裝，也不提供下載位置。
use super::{Version, cache, staging};
use crate::update::integration::{Edition, Outcome, Report, Startup};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    path::Path,
};

const RECORD: &str = "folderhelm-update.request";

fn text(from: Version, to: Version) -> String {
    format!("{from} {to}")
}

pub(super) fn begin(dir: &Path, from: Version, to: Version) -> anyhow::Result<File> {
    let path = dir.join(RECORD);
    let expected = text(from, to);
    cache::atomic_write(&path, expected.as_bytes())?;
    let file = staging::open_for_removal(&path)?;
    anyhow::ensure!(read(&file)? == Some((from, to)), "更新紀錄內容已改變");
    Ok(file)
}

fn read(mut file: &File) -> anyhow::Result<Option<(Version, Version)>> {
    let details = staging::Details::read(file)?;
    anyhow::ensure!(
        details.is_plain_file() && details.links == 1,
        "更新紀錄不是一般檔案"
    );
    if details.size > 128 {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let Some((a, b)) = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|x| x.split_once(' '))
    else {
        return Ok(None);
    };
    Ok(Version::parse(a)
        .zip(Version::parse(b))
        .filter(|(from, to)| from < to))
}

pub(super) fn inspect(dir: &Path, current: Version) -> Startup {
    let known = |finished| Startup::Known {
        edition: Edition::Automatic,
        finished,
    };
    let file = match staging::open_for_removal(&dir.join(RECORD)) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return known(None),
        Err(e) if staging::is_in_use(&e) => return Startup::InProgress,
        Err(e) => return Startup::Unknown(e.to_string()),
    };
    let pair = match read(&file) {
        Ok(v) => v,
        Err(e) => return Startup::Unknown(e.to_string()),
    };
    if let Err(e) = staging::dispose(&file) {
        return Startup::Unknown(e.to_string());
    }
    let Some((from, to)) = pair else {
        return Startup::Unknown("無法辨識上次更新紀錄，請重新確認。".into());
    };
    known(Some(Report {
        from: from.to_string(),
        to: to.to_string(),
        outcome: if current == to {
            Outcome::Installed
        } else {
            Outcome::Unknown
        },
        reopened: Some(current.to_string()),
        leftover: vec![],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn results_are_one_shot_and_never_apply_any_package() {
        let dir = std::env::temp_dir().join(staging::random_name().unwrap());
        fs::create_dir(&dir).unwrap();
        let from = Version::new(0, 1, 0);
        let to = Version::new(0, 1, 1);
        for (current, outcome) in [(from, Outcome::Unknown), (to, Outcome::Installed)] {
            let held = begin(&dir, from, to).unwrap();
            assert_eq!(inspect(&dir, from), Startup::InProgress);
            drop(held);
            let Startup::Known {
                finished: Some(report),
                ..
            } = inspect(&dir, current)
            else {
                panic!("missing report")
            };
            assert_eq!(report.outcome, outcome);
            assert_eq!(report.reopened, Some(current.to_string()));
            assert!(matches!(
                inspect(&dir, current),
                Startup::Known { finished: None, .. }
            ));
        }
        fs::write(dir.join(RECORD), b"bad data").unwrap();
        assert!(matches!(inspect(&dir, to), Startup::Unknown(_)));
        assert!(matches!(
            inspect(&dir, to),
            Startup::Known { finished: None, .. }
        ));
        fs::remove_dir(dir).unwrap();
    }
}
