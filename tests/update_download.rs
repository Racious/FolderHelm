//! 正式下載入口的測試。更新尚未開放，正式公鑰雖已內建也不會使用，因此任何情況都必須在連線之前停止。
//! 下載流程本身以模組內的測試驗證，見 `src/update/download/tests.rs`。

use folderhelm::update::{
    Version,
    download::{Cancellation, DownloadError, Progress, download},
    verify::ManifestError,
};

#[test]
fn official_entry_is_closed_until_updates_are_enabled() {
    for chosen in [
        Version::new(0, 0, 1),
        Version::current(),
        Version::new(0, 1, 1),
        Version::new(255, 255, 65_535),
    ] {
        let mut steps: Vec<Progress> = Vec::new();
        let result = download(chosen, &Cancellation::default(), &mut |step| {
            steps.push(step);
        });
        let failure = result.unwrap_err();
        assert!(matches!(
            failure.reason,
            DownloadError::Manifest(ManifestError::MissingKey)
        ));
        assert_eq!(failure.leftover, None);
        assert!(steps.is_empty(), "已經開始下載流程");
    }
}
