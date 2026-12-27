//! 更新清單的簽章驗證，以及安裝套件的串流驗證。協定見 README「更新驗證協定」。
//!
//! 只處理呼叫端交來的位元組：不連線、不寫檔，也不啟動任何程式。
//! 正式公鑰在 `production.rs`；是否開放更新由 `update::download` 決定。

mod manifest;
mod package;
pub(super) mod production;

pub use manifest::{
    MAX_MANIFEST_SIZE, MAX_PACKAGE_SIZE, ManifestError, Selection, VerifiedManifest,
    verify_manifest,
};
pub use package::{PackageError, VerifiedPackage, verify_package};
