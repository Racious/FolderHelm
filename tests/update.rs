//! 更新檢查的離線測試。發行資料來自固定檔案或記憶體，不連線。

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use folderhelm::update::{
    CheckError, Outcome, Release, Response, Version, evaluate,
    preferences::{FilePreferences, PreferenceStore, should_prompt, stop_skipping},
    state::{CheckState, Origin, Phase},
};

const CURRENT: Version = Version::new(0, 1, 0);

fn respond(status: u16, body: impl Into<Vec<u8>>) -> Result<Outcome, CheckError> {
    let body = body.into();
    evaluate(Ok(Response { status, body }), CURRENT)
}

fn release(tag: &str, notes: &str) -> String {
    serde_json::json!({
        "tag_name": tag, "draft": false, "prerelease": false, "body": notes,
        "html_url": "https://example.invalid/evil",
    })
    .to_string()
}

fn notes_of(notes: &str) -> String {
    match respond(200, release("v0.1.1", notes)) {
        Ok(Outcome::Available(release)) => release.notes,
        other => panic!("{other:?}"),
    }
}

#[test]
fn compares_versions_as_numbers_and_never_downgrades() {
    for (tag, latest) in [("v0.1.0", (0, 1, 0)), ("v0.0.9", (0, 0, 9))] {
        let latest = Version::new(latest.0, latest.1, latest.2);
        assert_eq!(
            respond(200, release(tag, "")),
            Ok(Outcome::UpToDate { latest })
        );
    }
    for tag in ["v0.1.1", "v0.2.0", "v1.0.0", "v0.1.10"] {
        assert!(matches!(
            respond(200, release(tag, "")),
            Ok(Outcome::Available(_))
        ));
    }
    let ten = Response {
        status: 200,
        body: release("v0.1.10", "").into(),
    };
    let newer = evaluate(Ok(ten), Version::new(0, 1, 9));
    assert!(
        matches!(newer, Ok(Outcome::Available(release)) if release.version.to_string() == "0.1.10")
    );
    assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn rejects_tags_that_are_not_plain_releases() {
    for tag in [
        "0.1.1",
        "V0.1.1",
        "v0.1",
        "v0.1.1.1",
        "v0.1.1-beta",
        "v0.1.1+1",
        "v0.1.01",
        "v+1.0.0",
        "v0.1.-1",
        "v0.1.",
        "v 0.1.1",
        "v0.1.1 ",
        "v０.1.1",
        "v0.1.18446744073709551616",
        "",
        "v",
    ] {
        assert_eq!(
            respond(200, release(tag, "")),
            Err(CheckError::Malformed),
            "{tag:?}"
        );
    }
    let largest = release("v0.1.18446744073709551615", "");
    assert!(matches!(respond(200, largest), Ok(Outcome::Available(_))));
}

#[test]
fn ignores_drafts_and_prereleases() {
    for (draft, prerelease) in [(true, false), (false, true)] {
        let body = serde_json::json!({
            "tag_name": "v9.0.0", "draft": draft, "prerelease": prerelease, "body": "",
        });
        assert_eq!(respond(200, body.to_string()), Ok(Outcome::NoRelease));
    }
}

#[test]
fn tells_missing_releases_apart_from_failures() {
    assert_eq!(respond(404, "{}"), Ok(Outcome::NoRelease));
    assert_eq!(respond(403, "{}"), Err(CheckError::RateLimited));
    assert_eq!(respond(429, "{}"), Err(CheckError::RateLimited));
    assert_eq!(respond(302, ""), Err(CheckError::Redirected));
    assert_eq!(respond(503, ""), Err(CheckError::Status(503)));
    for body in [
        "",
        "{",
        "[]",
        "null",
        "<html>",
        r#"{"tag_name":"v0.1.1"}"#,
        r#"{"draft":false,"prerelease":false}"#,
    ] {
        assert_eq!(respond(200, body), Err(CheckError::Malformed), "{body}");
    }
    assert_eq!(respond(200, vec![0xFF, 0xFE]), Err(CheckError::Malformed));
    for error in [
        CheckError::Offline,
        CheckError::Timeout,
        CheckError::TooLarge,
    ] {
        assert_eq!(evaluate(Err(error.clone()), CURRENT), Err(error.clone()));
        assert!(error.to_string().contains("重試"));
    }
}

#[test]
fn notes_stay_plain_text() {
    let link = "[點此更新](https://example.invalid) <a href=\"file:///C:/\">x</a>";
    assert_eq!(notes_of(link), link);
    assert_eq!(
        notes_of("一\r\n二\r三\u{0}\u{1b}[31m\u{202E}四\t五"),
        "一\n二\n三[31m四\t五"
    );
    assert_eq!(notes_of(" \r\n "), "");

    let long = notes_of(&"長".repeat(100_000));
    assert!(long.starts_with("長長") && long.ends_with("（內容過長，其餘請至官方發行頁查看。）"));
    assert!(long.chars().count() < 20_100);

    let null = r#"{"tag_name":"v0.1.1","draft":false,"prerelease":false,"body":null}"#;
    assert!(
        matches!(respond(200, null), Ok(Outcome::Available(release)) if release.notes.is_empty())
    );
}

fn available(patch: u64) -> Result<Outcome, CheckError> {
    let version = Version::new(0, 1, patch);
    Ok(Outcome::Available(Release {
        version,
        notes: String::new(),
    }))
}

#[test]
fn manual_check_overrides_a_late_automatic_result() {
    let mut state = CheckState::default();
    let automatic = state.begin(Origin::Automatic).unwrap();
    assert_eq!(state.phase(), &Phase::Idle, "自動檢查不顯示進度");
    let manual = state.begin(Origin::Manual).unwrap();
    assert_eq!(state.begin(Origin::Manual), None, "連點不重複檢查");
    assert_eq!(state.finish(automatic, available(9)), None);
    assert_eq!(state.phase(), &Phase::Checking);
    assert_eq!(state.finish(manual, available(1)), Some(Origin::Manual));
    // 自動結果比手動更晚回來，也不得覆蓋。
    assert_eq!(state.finish(automatic, available(9)), None);
    assert_eq!(
        state.finish(manual, available(9)),
        None,
        "同一結果不套用兩次"
    );
    assert_eq!(state.phase(), &Phase::Done(available(1).unwrap()));
    assert_eq!(state.begin(Origin::Automatic), None);
}

#[test]
fn automatic_check_runs_once_and_stays_quiet() {
    for quiet in [
        Err(CheckError::Offline),
        Ok(Outcome::NoRelease),
        Ok(Outcome::UpToDate { latest: CURRENT }),
    ] {
        let mut state = CheckState::default();
        let id = state.begin(Origin::Automatic).unwrap();
        assert_eq!(state.finish(id, quiet), Some(Origin::Automatic));
        assert_eq!(state.phase(), &Phase::Idle);
        assert_eq!(state.begin(Origin::Automatic), None);
    }
}

#[test]
fn failed_manual_check_can_be_retried() {
    let mut state = CheckState::default();
    for error in [
        CheckError::Timeout,
        CheckError::RateLimited,
        CheckError::Malformed,
    ] {
        let id = state.begin(Origin::Manual).unwrap();
        assert_eq!(state.finish(id, Err(error.clone())), Some(Origin::Manual));
        assert_eq!(state.phase(), &Phase::Failed(error));
    }
    let id = state.begin(Origin::Manual).unwrap();
    state.finish(id, Ok(Outcome::NoRelease));
    assert_eq!(state.phase(), &Phase::Done(Outcome::NoRelease));
}

/// 每項測試各用一個隔離資料夾，不碰使用者的偏好。
fn isolated(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("update {name}"));
    let _ = fs::remove_dir_all(&folder);
    folder
}

#[test]
fn skipping_applies_to_one_version_and_survives_restart() {
    let folder = isolated("略過");
    let (one, two) = (Version::new(0, 1, 1), Version::new(0, 2, 0));
    // 每次重新建立，模擬重新啟動。
    let store = || FilePreferences::in_folder(&folder);

    assert!(should_prompt(&store(), one));
    assert!(!folder.exists(), "只讀取時不得建立檔案");
    store().set_skipped(Some(one)).unwrap();
    assert!(!should_prompt(&store(), one));
    assert!(should_prompt(&store(), two));

    // 對其他版本選再提醒，不影響原本的略過。
    stop_skipping(&store(), two).unwrap();
    assert!(!should_prompt(&store(), one));
    stop_skipping(&store(), one).unwrap();
    assert!(should_prompt(&store(), one));
    stop_skipping(&store(), one).unwrap();

    store().set_skipped(Some(one)).unwrap();
    store().set_skipped(Some(two)).unwrap();
    assert_eq!(store().skipped().unwrap(), Some(two));
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "不得留下暫存檔");
}

#[test]
fn damaged_preferences_never_hide_an_update() {
    let folder = isolated("損壞");
    fs::create_dir_all(&folder).unwrap();
    let store = FilePreferences::in_folder(&folder);
    let version = Version::new(0, 1, 1);
    let huge = format!("{{\"skipped_version\":\"0.1.1\"}}{}", " ".repeat(5000));
    for text in [
        "",
        "{",
        "[]",
        r#"{"skipped_version":1}"#,
        r#"{"skipped_version":"v0.1.1"}"#,
        &huge,
    ] {
        fs::write(folder.join("update.json"), text).unwrap();
        assert_eq!(
            store.skipped().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(should_prompt(&store, version));
        stop_skipping(&store, version).unwrap();
    }
    // 仍可由使用者的選擇覆寫。
    store.set_skipped(Some(version)).unwrap();
    assert!(!should_prompt(&store, version));
}

#[test]
fn storage_failures_are_reported_and_keep_the_old_choice() {
    let root = isolated("失敗");
    let version = Version::new(0, 1, 1);
    // 設定資料夾的位置被檔案佔用，無法建立。
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("佔用"), b"x").unwrap();
    let blocked = FilePreferences::in_folder(root.join("佔用"));
    assert!(blocked.set_skipped(Some(version)).is_err());

    // 其他程式開啟中且不分享刪除權，既不能取代也不能清除。
    use std::os::windows::fs::OpenOptionsExt;
    let store = FilePreferences::in_folder(root.join("設定"));
    store.set_skipped(Some(version)).unwrap();
    let path = root.join("設定").join("update.json");
    let share_read = 1;
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(share_read)
        .open(&path)
        .unwrap();
    assert!(store.set_skipped(Some(Version::new(0, 2, 0))).is_err());
    assert!(stop_skipping(&store, version).is_err());
    drop(lock);
    assert_eq!(store.skipped().unwrap(), Some(version));
    assert_eq!(
        fs::read_dir(root.join("設定")).unwrap().count(),
        1,
        "不得留下暫存檔"
    );
    stop_skipping(&store, version).unwrap();
}

#[test]
fn saving_never_touches_a_file_it_did_not_create() {
    let folder = isolated("同名暫存檔");
    fs::create_dir_all(&folder).unwrap();
    let store = FilePreferences::in_folder(&folder);
    let other = folder.join(format!("update.json.{}.tmp", std::process::id()));
    fs::write(&other, "別人的內容").unwrap();
    let kept = || fs::read_to_string(&other).unwrap() == "別人的內容";

    let version = Version::new(0, 1, 1);
    store.set_skipped(Some(version)).unwrap();
    assert_eq!(store.skipped().unwrap(), Some(version));
    assert!(kept(), "成功寫入時動到他檔");

    // 目的檔鎖住時換名失敗，清理也只能針對自己建立的檔案。
    use std::os::windows::fs::OpenOptionsExt;
    let share_read = 1;
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(share_read)
        .open(folder.join("update.json"))
        .unwrap();
    assert!(store.set_skipped(Some(Version::new(0, 2, 0))).is_err());
    drop(lock);
    assert!(kept(), "寫入失敗時動到他檔");
    assert_eq!(store.skipped().unwrap(), Some(version));
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2, "留下了暫存檔");
}

#[test]
fn saving_fails_safely_when_no_temporary_name_is_free() {
    let folder = isolated("暫存名稱用盡");
    let store = FilePreferences::in_folder(&folder);
    let version = Version::new(0, 1, 1);
    store.set_skipped(Some(version)).unwrap();
    let process = std::process::id();
    let mut names = vec![format!("update.json.{process}.tmp")];
    names.extend((1..30).map(|n| format!("update.json.{process}-{n}.tmp")));
    for name in &names {
        fs::write(folder.join(name), name).unwrap();
    }

    let error = store.set_skipped(Some(Version::new(0, 2, 0))).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(store.skipped().unwrap(), Some(version));
    for name in &names {
        assert_eq!(&fs::read_to_string(folder.join(name)).unwrap(), name);
    }
    assert_eq!(fs::read_dir(&folder).unwrap().count(), names.len() + 1);
}
