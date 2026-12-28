//! 發行者驗證。SDK 的雜湊來自同一份清單，清單與套件一起被換掉就無法察覺，因此先驗證清單的簽章。
//!
//! 簽章涵蓋識別碼、通道與清單的原始位元組。通過後，後續判斷都使用記憶體中的同一份資料，
//! 不再讀取磁碟上的清單；套件也是讀進記憶體後才核對。
//!
//! 這不是 Windows 的 Authenticode 簽章，不影響系統對執行檔的警告。

use std::{
    collections::BTreeSet,
    fmt, fs, io,
    io::{Cursor, Read},
    path::Path,
    sync::mpsc::Sender,
};

use super::{MAIN_EXE, Version};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use velopack::{
    Error, VelopackAsset, VelopackAssetFeed,
    bundle::{Manifest, read_manifest_from_string},
    sources::UpdateSource,
};
use zip::ZipArchive;

use super::APP_ID;

pub const CHANNEL: &str = "win";
const FEED: &str = "releases.win.json";
const SIGNATURE: &str = "releases.win.json.sig";

const MAX_FEED_SIZE: u64 = 1024 * 1024;
const MAX_PACKAGE_SIZE: u64 = 128 * 1024 * 1024;
const MAX_MANIFEST_SIZE: u64 = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum TrustError {
    Read(io::ErrorKind),
    TooLarge,
    /// 公鑰不是有效的 Ed25519 公鑰。
    Key,
    /// 簽章與公鑰、識別碼、通道或內容不符。
    Signature,
    /// 簽章正確，但清單不是規定的格式。
    Malformed,
    /// 簽章與格式正確，但這個欄位不能接受。
    Asset(&'static str),
    /// 清單沒有這一版。
    Missing,
    /// 沒有比目前版本新。
    NotNewer,
    /// 套件與清單不符。
    Package(&'static str),
}

impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(kind) => write!(f, "無法讀取更新資料：{kind}"),
            Self::TooLarge => f.write_str("更新資料過大。"),
            Self::Key => f.write_str("更新公鑰無效。"),
            Self::Signature => f.write_str("更新清單的簽章不符。"),
            Self::Malformed => f.write_str("更新清單的格式不正確。"),
            Self::Asset(field) => write!(f, "更新清單的 {field} 欄位不正確。"),
            Self::Missing => f.write_str("更新清單沒有這個版本。"),
            Self::NotNewer => f.write_str("這個版本沒有比目前新。"),
            Self::Package(part) => write!(f, "更新套件的 {part} 與清單不符。"),
        }
    }
}

impl std::error::Error for TrustError {}

/// 實際簽署的內容。清單沒有記載通道，因此一併簽入，避免其他通道的清單被拿來使用。
pub fn signed_message(channel: &str, feed: &[u8]) -> Vec<u8> {
    [format!("{APP_ID}\n{channel}\n").as_bytes(), feed].concat()
}

/// 與 SDK 的型別不同，不接受重複、缺少或不認得的欄位。
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "PascalCase")]
struct Feed {
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "PascalCase")]
struct Asset {
    package_id: String,
    version: String,
    r#type: String,
    file_name: String,
    #[serde(rename = "SHA1")]
    sha1: String,
    #[serde(rename = "SHA256")]
    sha256: String,
    size: u64,
    notes_markdown: String,
    #[serde(rename = "NotesHTML")]
    notes_html: String,
}

impl Asset {
    fn check(self) -> Result<VelopackAsset, TrustError> {
        let require = |valid: bool, field| valid.then_some(()).ok_or(TrustError::Asset(field));
        require(self.package_id == APP_ID, "PackageId")?;
        // 只發行完整套件；差分更新沒有經過驗證。
        require(self.r#type == "Full", "Type")?;
        let version = Version::parse(&self.version).ok_or(TrustError::Asset("Version"))?;
        // 檔名必須由識別碼與版本決定，因此不可能帶有路徑。
        require(self.file_name == package_name(version), "FileName")?;
        let digest = self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit());
        require(digest, "SHA256")?;
        require((1..=MAX_PACKAGE_SIZE).contains(&self.size), "Size")?;
        Ok(VelopackAsset {
            PackageId: self.package_id,
            Version: self.version,
            Type: self.r#type,
            FileName: self.file_name,
            SHA1: self.sha1,
            SHA256: self.sha256,
            Size: self.size,
            NotesMarkdown: self.notes_markdown,
            NotesHtml: self.notes_html,
        })
    }
}

fn package_name(version: Version) -> String {
    format!("{APP_ID}-{version}-full.nupkg")
}

/// 簽章與所有欄位都通過檢查的清單，只能由本模組產生。可直接作為 SDK 的更新來源。
#[derive(Clone, Debug)]
pub struct TrustedFeed(VelopackAssetFeed);

impl TrustedFeed {
    /// 讀取資料夾中的清單與簽章並驗證。`key` 必須來自程式本身，不可取自這個資料夾。
    pub fn open(key: &[u8; 32], folder: &Path) -> Result<Self, TrustError> {
        let feed = read(&folder.join(FEED), MAX_FEED_SIZE)?;
        let signature = read(&folder.join(SIGNATURE), Signature::BYTE_SIZE as u64)?;
        Self::verify(key, &feed, &signature)
    }

    pub fn verify(key: &[u8; 32], feed: &[u8], signature: &[u8]) -> Result<Self, TrustError> {
        if feed.len() as u64 > MAX_FEED_SIZE {
            return Err(TrustError::TooLarge);
        }
        let key = VerifyingKey::from_bytes(key).ok();
        let key = key.filter(|key| !key.is_weak()).ok_or(TrustError::Key)?;
        let signature = Signature::from_slice(signature).map_err(|_| TrustError::Signature)?;
        key.verify_strict(&signed_message(CHANNEL, feed), &signature)
            .map_err(|_| TrustError::Signature)?;

        let feed: Feed = serde_json::from_slice(feed).map_err(|_| TrustError::Malformed)?;
        let mut versions = BTreeSet::new();
        let mut assets = Vec::new();
        for asset in feed.assets {
            let asset = asset.check()?;
            if !versions.insert(asset.Version.clone()) {
                return Err(TrustError::Asset("Version"));
            }
            assets.push(asset);
        }
        Ok(Self(VelopackAssetFeed { Assets: assets }))
    }

    pub(super) fn latest(&self) -> Option<&VelopackAsset> {
        self.0
            .Assets
            .iter()
            .max_by_key(|a| Version::parse(&a.Version))
    }

    /// 讀取 `chosen` 的套件，核對大小、雜湊與套件內的身分。
    pub fn open_package(
        &self,
        current: Version,
        chosen: Version,
        folder: &Path,
    ) -> Result<TrustedPackage, TrustError> {
        let name = package_name(chosen);
        let asset = self.0.find(&name).ok_or(TrustError::Missing)?;
        if chosen <= current {
            return Err(TrustError::NotNewer);
        }
        let content = read(&folder.join(name), asset.Size).map_err(|error| match error {
            TrustError::TooLarge => TrustError::Package("大小"),
            error => error,
        })?;
        self.verify_bytes(current, chosen, content)
    }

    pub(super) fn verify_bytes(
        &self,
        current: Version,
        chosen: Version,
        content: Vec<u8>,
    ) -> Result<TrustedPackage, TrustError> {
        let asset = self
            .0
            .find(&package_name(chosen))
            .ok_or(TrustError::Missing)?;
        if chosen <= current {
            return Err(TrustError::NotNewer);
        }
        if content.len() as u64 != asset.Size {
            return Err(TrustError::Package("大小"));
        }
        let digest = format!("{:x}", Sha256::digest(&content));
        if !digest.eq_ignore_ascii_case(&asset.SHA256) {
            return Err(TrustError::Package("SHA-256"));
        }
        inspect(&content, chosen)?;
        Ok(TrustedPackage {
            version: chosen,
            content,
        })
    }
}

/// 內容已核對的完整套件。持有的就是核對過的位元組，磁碟上的檔案之後改變也不受影響。
#[derive(Debug)]
pub struct TrustedPackage {
    version: Version,
    content: Vec<u8>,
}

impl TrustedPackage {
    pub fn version(&self) -> Version {
        self.version
    }

    pub fn content(&self) -> &[u8] {
        &self.content
    }
}

/// 套件有兩份資訊檔：SDK 更新時讀 `.nuspec`，安裝後讀 `sq.version`。兩份必須相同。
fn inspect(content: &[u8], version: Version) -> Result<(), TrustError> {
    let mut archive =
        ZipArchive::new(Cursor::new(content)).map_err(|_| TrustError::Package("格式"))?;
    let names: Vec<_> = archive.file_names().map(str::to_owned).collect();
    let mut manifests = names.iter().filter(|name| name.ends_with(".nuspec"));
    let (Some(name), None) = (manifests.next(), manifests.next()) else {
        return Err(TrustError::Package("資訊檔"));
    };
    let text = read_entry(&mut archive, name)?;
    if text != read_entry(&mut archive, "lib/app/sq.version")? {
        return Err(TrustError::Package("資訊檔"));
    }
    let manifest = read_manifest_from_string(&text).map_err(|_| TrustError::Package("資訊檔"))?;
    let program = format!("lib/app/{MAIN_EXE}");
    for (valid, part) in [
        (manifest.id == APP_ID, "識別碼"),
        (manifest.version.to_string() == version.to_string(), "版本"),
        (manifest.channel == CHANNEL, "通道"),
        (manifest.main_exe == MAIN_EXE, "主程式"),
        (names.contains(&program), "主程式"),
        (manifest.os == "win", "平台"),
        (manifest.machine_architecture == "x64", "平台"),
    ] {
        if !valid {
            return Err(TrustError::Package(part));
        }
    }
    Ok(())
}

fn read_entry(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<String, TrustError> {
    let invalid = TrustError::Package("資訊檔");
    let Ok(entry) = archive.by_name(name) else {
        return Err(invalid);
    };
    let mut text = String::new();
    match entry.take(MAX_MANIFEST_SIZE + 1).read_to_string(&mut text) {
        Ok(length) if length as u64 <= MAX_MANIFEST_SIZE => Ok(text),
        _ => Err(invalid),
    }
}

/// 最多比上限多讀一個位元組，用來判斷是否過大。
fn read(path: &Path, limit: u64) -> Result<Vec<u8>, TrustError> {
    let failed = |error: io::Error| TrustError::Read(error.kind());
    let file = fs::File::open(path).map_err(failed)?;
    let mut content = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut content)
        .map_err(failed)?;
    if content.len() as u64 > limit {
        return Err(TrustError::TooLarge);
    }
    Ok(content)
}

impl UpdateSource for TrustedFeed {
    /// 每次都回傳同一份驗證過的資料。
    fn get_release_feed(
        &self,
        channel: &str,
        app: &Manifest,
        _: &str,
    ) -> Result<VelopackAssetFeed, Error> {
        if channel != CHANNEL || app.id != APP_ID {
            let message = format!("清單不屬於 {} 的 {channel} 通道", app.id);
            return Err(Error::NotSupported(message));
        }
        Ok(self.0.clone())
    }

    /// 原型只做到驗證，不把套件交給 SDK。
    fn download_release_entry(
        &self,
        _: &VelopackAsset,
        _: &Path,
        _: Option<Sender<i16>>,
    ) -> Result<(), Error> {
        Err(Error::NotSupported("原型不下載更新".into()))
    }
}
