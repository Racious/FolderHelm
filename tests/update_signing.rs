//! 以本專案的驗證程式，直接核對發行端簽署工具（`packaging/windows/sign-update.mjs`）的產物。
//!
//! 樣本由 Node.js 22 當場產生：臨時的測試金鑰、無害的 MSI，不安裝任何套件。需要 `node`。

use std::{
    fs,
    io::Cursor,
    path::PathBuf,
    process::Command,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

use folderhelm::update::{
    Version,
    verify::{
        ManifestError, PackageError, Selection, VerifiedManifest, VerifiedPackage, verify_manifest,
    },
};

const V010: Version = Version::new(0, 1, 0);
const V011: Version = Version::new(0, 1, 1);
const V012: Version = Version::new(0, 1, 2);

/// 簽署工具輸出的完整位元組。
struct Release {
    public_key: Vec<u8>,
    manifest: Vec<u8>,
    signature: Vec<u8>,
    package: Vec<u8>,
}

/// 離開時移除，準備失敗也一樣。
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 所有測試共用一份樣本，讀入記憶體後就移除檔案。
fn release() -> &'static Release {
    static RELEASE: OnceLock<Release> = OnceLock::new();
    RELEASE.get_or_init(|| {
        let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let parent = repository.join("target/tmp");
        fs::create_dir_all(&parent).unwrap();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let name = format!("簽署 樣本-{}-{}", std::process::id(), now.as_nanos());
        let folder = Folder(parent.join(name));
        fs::create_dir(&folder.0).unwrap();

        let output = Command::new("node")
            .arg(repository.join("packaging/windows/test-sign-update.mjs"))
            .arg("--sample")
            .arg(&folder.0)
            .output()
            .expect("需要 Node.js 22");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let read = |name: &str| fs::read(folder.0.join(name)).unwrap();
        Release {
            public_key: read("public-key"),
            manifest: read("release/FolderHelm-update.json"),
            signature: read("release/FolderHelm-update.json.sig"),
            package: read("release/FolderHelm-0.1.1-x64.msi"),
        }
    })
}

impl Release {
    fn verify(&self, current: Version, chosen: Version) -> Result<VerifiedManifest, ManifestError> {
        let selection = Selection { current, chosen };
        verify_manifest(
            Some(&self.public_key),
            &self.manifest,
            &self.signature,
            selection,
        )
    }

    /// 以指定的公鑰、清單與簽章驗證，版本都正確。
    fn verify_with(&self, key: &[u8], manifest: &[u8], signature: &[u8]) -> ManifestError {
        let selection = Selection {
            current: V010,
            chosen: V011,
        };
        verify_manifest(Some(key), manifest, signature, selection).unwrap_err()
    }
}

#[test]
fn a_signed_release_is_accepted_byte_for_byte() {
    let release = release();
    let manifest = release.verify(V010, V011).unwrap();
    assert_eq!(manifest.version(), V011);
    assert_eq!(manifest.asset(), "FolderHelm-0.1.1-x64.msi");
    assert_eq!(manifest.size(), release.package.len() as u64);
    VerifiedPackage::from_start(&manifest, Cursor::new(&release.package)).unwrap();

    assert_eq!(release.signature.len(), 64);
    assert_eq!(release.manifest.first(), Some(&b'{'), "不可有 BOM");
    assert_eq!(release.manifest.last(), Some(&b'}'), "不可有換行");
}

#[test]
fn a_signed_release_only_updates_to_the_chosen_newer_version() {
    let release = release();
    assert_eq!(release.verify(V010, V012), Err(ManifestError::NotChosen));
    assert_eq!(release.verify(V011, V011), Err(ManifestError::NotNewer));
    assert_eq!(release.verify(V012, V011), Err(ManifestError::NotNewer));
}

#[test]
fn changed_manifests_signatures_and_keys_are_rejected() {
    let release = release();
    let (key, manifest, signature) = (&release.public_key, &release.manifest, &release.signature);

    for at in [0, manifest.len() / 2, manifest.len() - 1] {
        let mut changed = manifest.clone();
        changed[at] ^= 1;
        let error = release.verify_with(key, &changed, signature);
        assert_eq!(error, ManifestError::SignatureMismatch, "{at}");
    }
    let longer = [manifest.as_slice(), b"\n"].concat();
    let error = release.verify_with(key, &longer, signature);
    assert_eq!(error, ManifestError::SignatureMismatch);

    for length in [0, 32, 63] {
        let error = release.verify_with(key, manifest, &signature[..length]);
        assert_eq!(error, ManifestError::SignatureLength, "{length}");
    }
    let mut changed = signature.clone();
    changed[0] ^= 1;
    let error = release.verify_with(key, manifest, &changed);
    assert_eq!(error, ManifestError::SignatureMismatch);

    // RFC 8032 第 7.1 節測試向量 1 的公鑰，與臨時金鑰無關。
    let text = include_str!("fixtures/update/verify/test-public-key.hex");
    let other: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect();
    let error = release.verify_with(&other, manifest, signature);
    assert_eq!(error, ManifestError::SignatureMismatch);
}

#[test]
fn changed_packages_are_rejected() {
    let release = release();
    let manifest = release.verify(V010, V011).unwrap();
    let verify = |package: &[u8]| {
        VerifiedPackage::from_start(&manifest, Cursor::new(package.to_vec())).unwrap_err()
    };
    let package = release.package.as_slice();

    let mut changed = package.to_vec();
    changed[package.len() / 2] ^= 1;
    assert!(matches!(verify(&changed), PackageError::DigestMismatch));
    assert!(matches!(verify(&[]), PackageError::Truncated { actual: 0 }));
    let short = &package[..package.len() - 1];
    assert!(matches!(verify(short), PackageError::Truncated { .. }));
    let long = [package, b"x"].concat();
    assert!(matches!(verify(&long), PackageError::TooLong));
}
