//! 更新清單與安裝套件驗證的離線測試。金鑰全部是公開或只存在記憶體的測試值，不可用於發行。
//!
//! `fixtures/update/verify` 的樣本由 Node.js 內建的密碼學模組產生，用來和本專案的實作互相核對：
//! 私鑰種子為 RFC 8032 第 7.1 節的測試向量 1，簽章對象是清單檔的完整位元組。
//! 樣本都是沒有結尾換行的單行文字，避免 Git 轉換換行時破壞簽章。

use std::{
    fs,
    io::{self, Cursor, Read, Seek, SeekFrom},
    path::Path,
};

use ed25519_dalek::{Signer, SigningKey};
use folderhelm::update::{
    Version,
    verify::{
        MAX_MANIFEST_SIZE, ManifestError, PackageError, Selection, VerifiedManifest,
        VerifiedPackage, verify_manifest, verify_package,
    },
};

const MANIFEST: &str = include_str!("fixtures/update/verify/FolderHelm-update.json");
const SIGNATURE: &str = include_str!("fixtures/update/verify/signature.hex");
const PUBLIC_KEY: &str = include_str!("fixtures/update/verify/test-public-key.hex");
/// 「abc」的 SHA-256，取自 FIPS 180 的公開範例。
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

const SELECTION: Selection = Selection {
    current: Version::new(0, 1, 0),
    chosen: Version::new(0, 1, 1),
};

fn hex(text: &str) -> Vec<u8> {
    let byte = |at| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
    (0..text.len()).step_by(2).map(byte).collect()
}

/// 只存在於測試記憶體的金鑰。
fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// 以測試金鑰重新簽署後驗證，用來檢查簽章正確但內容有誤的清單。
fn signed_for(
    manifest: impl AsRef<[u8]>,
    selection: Selection,
) -> Result<VerifiedManifest, ManifestError> {
    let manifest = manifest.as_ref();
    let signature = key().sign(manifest).to_bytes();
    let public = key().verifying_key().to_bytes();
    verify_manifest(Some(&public), manifest, &signature, selection)
}

fn signed(manifest: impl AsRef<[u8]>) -> Result<VerifiedManifest, ManifestError> {
    signed_for(manifest, SELECTION)
}

/// 替換固定樣本中的一段文字；找不到即為測試本身寫錯。
fn with(from: &str, to: &str) -> String {
    assert_eq!(MANIFEST.matches(from).count(), 1, "{from}");
    MANIFEST.replace(from, to)
}

/// 版本與檔名一致的清單。
fn versioned(version: &str) -> String {
    MANIFEST.replace("0.1.1", version)
}

#[test]
fn accepts_a_manifest_signed_by_another_implementation() {
    let manifest = verify_manifest(
        Some(&hex(PUBLIC_KEY)),
        MANIFEST.as_bytes(),
        &hex(SIGNATURE),
        SELECTION,
    )
    .unwrap();
    assert_eq!(manifest.version(), Version::new(0, 1, 1));
    assert_eq!(manifest.asset(), "FolderHelm-0.1.1-x64.msi");
    assert_eq!(manifest.size(), 3);
    assert_eq!(manifest.sha256().as_slice(), hex(ABC));
}

#[test]
fn rejects_missing_wrong_and_weak_keys() {
    let verify = |key: Option<&[u8]>, signature: &[u8]| {
        verify_manifest(key, MANIFEST.as_bytes(), signature, SELECTION).unwrap_err()
    };
    let signature = hex(SIGNATURE);
    assert_eq!(verify(None, &signature), ManifestError::MissingKey);
    let other = key().verifying_key().to_bytes();
    let wrong = verify(Some(&other), &signature);
    assert_eq!(wrong, ManifestError::SignatureMismatch);

    let public = hex(PUBLIC_KEY);
    let long = [public.as_slice(), &[0]].concat();
    for key in [&[][..], &public[..31], &long] {
        assert_eq!(verify(Some(key), &signature), ManifestError::UnusableKey);
    }

    // 這種簽章在寬鬆的驗證下，對弱公鑰與任何內容都成立。
    let mut identity = [0; 32];
    identity[0] = 1;
    let universal = [identity, [0; 32]].concat();
    let mut order_two = [0xFF; 32];
    (order_two[0], order_two[31]) = (0xEC, 0x7F);
    let not_a_point = std::array::from_fn(|at| if at == 0 { 2 } else { 0 });
    for key in [identity, [0; 32], order_two, not_a_point] {
        assert_eq!(verify(Some(&key), &universal), ManifestError::UnusableKey);
    }
}

#[test]
fn rejects_every_altered_signature() {
    let verify = |signature: &[u8]| {
        let key = hex(PUBLIC_KEY);
        verify_manifest(Some(&key), MANIFEST.as_bytes(), signature, SELECTION).unwrap_err()
    };
    let signature = hex(SIGNATURE);
    let long = [signature.as_slice(), &[0]].concat();
    for wrong in [&[][..], &signature[..63], &long, SIGNATURE.as_bytes()] {
        assert_eq!(verify(wrong), ManifestError::SignatureLength);
    }
    for at in 0..64 {
        let mut altered = signature.clone();
        altered[at] ^= 1;
        assert_eq!(verify(&altered), ManifestError::SignatureMismatch, "{at}");
    }

    // 後半加上群的階，數學上等價，但不是標準寫法。
    let order = hex("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010");
    let mut equivalent = signature;
    let mut carry = 0;
    for (byte, add) in equivalent[32..].iter_mut().zip(order) {
        let sum = u16::from(*byte) + u16::from(add) + carry;
        *byte = sum as u8;
        carry = sum >> 8;
    }
    assert_eq!(verify(&equivalent), ManifestError::SignatureMismatch);
}

#[test]
fn rejects_any_change_to_the_signed_bytes() {
    let verify = |manifest: &[u8]| {
        let (key, signature) = (hex(PUBLIC_KEY), hex(SIGNATURE));
        verify_manifest(Some(&key), manifest, &signature, SELECTION).unwrap_err()
    };
    let original = MANIFEST.as_bytes();
    for at in 0..original.len() {
        let mut altered = original.to_vec();
        altered[at] ^= 1;
        assert_eq!(verify(&altered), ManifestError::SignatureMismatch, "{at}");
    }
    // 語意相同，但位元組不同。
    for altered in [
        format!("{MANIFEST}\n"),
        format!(" {MANIFEST}"),
        MANIFEST.replacen(',', ", ", 1),
        format!("\u{FEFF}{MANIFEST}"),
        String::new(),
    ] {
        assert_eq!(
            verify(altered.as_bytes()),
            ManifestError::SignatureMismatch,
            "{altered:?}"
        );
    }
}

#[test]
fn signature_is_checked_before_the_content() {
    // 內容與簽章都不對時，只會得知簽章不符。
    let public = key().verifying_key().to_bytes();
    let result = verify_manifest(Some(&public), b"not json", &[0; 64], SELECTION);
    assert_eq!(result, Err(ManifestError::SignatureMismatch));
    assert_eq!(signed("not json"), Err(ManifestError::Malformed));
}

#[test]
fn size_limit_is_inclusive() {
    let padded = |size| format!("{MANIFEST:<size$}");
    assert_eq!(padded(MAX_MANIFEST_SIZE).len(), 16_384);
    assert!(signed(padded(MAX_MANIFEST_SIZE)).is_ok());
    let over = signed(padded(MAX_MANIFEST_SIZE + 1));
    assert_eq!(over, Err(ManifestError::TooLarge));
}

#[test]
fn accepts_equivalent_json_but_not_other_shapes() {
    assert!(signed(MANIFEST).is_ok());
    assert!(signed(format!("\r\n {} \n", MANIFEST.replace(',', ",\n  "))).is_ok());

    let mut malformed: Vec<Vec<u8>> = [
        // 重複，包括以跳脫字元表示的同名欄位。
        with(r#""size":3"#, r#""size":3,"size":3"#),
        with(r#""size":3"#, r#""size":3,"\u0073ize":3"#),
        // 未知與大小寫不同。
        with(r#""size":3"#, r#""size":3,"url":"https://example.invalid""#),
        with(r#""size""#, r#""Size""#),
        // 型別錯誤。
        with(r#""schema":1"#, r#""schema":"1""#),
        with(r#""schema":1"#, r#""schema":1.0"#),
        with(r#""schema":1"#, r#""schema":true"#),
        with(r#""size":3"#, r#""size":"3""#),
        with(r#""size":3"#, r#""size":3.0"#),
        with(r#""size":3"#, r#""size":3e0"#),
        with(r#""size":3"#, r#""size":-3"#),
        with(r#""size":3"#, r#""size":null"#),
        with(r#""size":3"#, r#""size":18446744073709551616"#),
        with(r#""FolderHelm""#, r#"["FolderHelm"]"#),
        with(r#""windows-x86_64""#, "null"),
        // 尾隨資料、註解與不完整的內容。
        format!("{MANIFEST}{MANIFEST}"),
        format!("{MANIFEST},"),
        format!("{MANIFEST}\0"),
        format!("{MANIFEST}//"),
        MANIFEST[..MANIFEST.len() - 1].into(),
        with(r#"015ad"}"#, r#"015ad",}"#),
        // 不是物件，或帶有 BOM。
        format!("[{MANIFEST}]"),
        format!(
            r#"[1,"FolderHelm","windows-x86_64","0.1.1","FolderHelm-0.1.1-x64.msi",3,"{ABC}"]"#
        ),
        "null".into(),
        String::new(),
        format!("\u{FEFF}{MANIFEST}"),
    ]
    .map(String::into_bytes)
    .into();
    // 缺少任何一個欄位。
    let fields: Vec<_> = MANIFEST[1..MANIFEST.len() - 1].split(',').collect();
    assert_eq!(fields.len(), 7);
    for missing in 0..fields.len() {
        let mut rest = fields.clone();
        rest.remove(missing);
        malformed.push(format!("{{{}}}", rest.join(",")).into());
    }
    // 未跳脫的控制字元、不是 UTF-8，以及 UTF-16。
    malformed.push(with("windows", "\u{1}indows").into());
    let mut invalid = MANIFEST.as_bytes().to_vec();
    invalid[24] = 0xFF;
    malformed.push(invalid);
    malformed.push(MANIFEST.encode_utf16().flat_map(u16::to_le_bytes).collect());

    for manifest in malformed {
        assert_eq!(
            signed(&manifest),
            Err(ManifestError::Malformed),
            "{}",
            String::from_utf8_lossy(&manifest)
        );
    }
}

#[test]
fn rejects_unacceptable_field_values() {
    let upper = ABC.to_uppercase();
    let not_hex = ABC.replace('f', "g");
    let accented = format!("é{}", &ABC[2..]);
    for (field, from, values) in [
        (
            "schema",
            r#""schema":1"#,
            &[r#""schema":0"#, r#""schema":2"#][..],
        ),
        (
            "product",
            r#""FolderHelm""#,
            &[
                r#""folderhelm""#,
                r#""FolderHelm ""#,
                r#""MangaFolio""#,
                r#""""#,
            ],
        ),
        (
            "target",
            "windows-x86_64",
            &[
                "windows-aarch64",
                "windows-i686",
                "linux-x86_64",
                "Windows-x86_64",
            ],
        ),
        (
            "asset",
            "FolderHelm-0.1.1-x64.msi",
            &[
                "FolderHelm-0.1.2-x64.msi",
                "FolderHelm-0.1.1-arm64.msi",
                "FolderHelm-0.1.1-x64.exe",
                "folderhelm-0.1.1-x64.msi",
                "../FolderHelm-0.1.1-x64.msi",
                r"..\\FolderHelm-0.1.1-x64.msi",
                r"C:\\FolderHelm-0.1.1-x64.msi",
                "FolderHelm-0.1.1-x64.msi:stream",
                "FolderHelm-0.1.1-x64.msi ",
                "https://example.invalid/FolderHelm-0.1.1-x64.msi",
                "",
            ],
        ),
        (
            "size",
            r#""size":3"#,
            &[
                r#""size":0"#,
                r#""size":536870913"#,
                r#""size":18446744073709551615"#,
            ],
        ),
        (
            "sha256",
            ABC,
            &["", &ABC[1..], &ABC[..62], &upper, &not_hex, &accented],
        ),
    ] {
        for value in values {
            let result = signed(with(from, value));
            assert_eq!(result, Err(ManifestError::Field(field)), "{value}");
        }
    }
    let largest = signed(with(r#""size":3"#, r#""size":536870912"#)).unwrap();
    assert_eq!(largest.size(), 536_870_912);
}

#[test]
fn version_must_be_the_chosen_one_and_newer() {
    let pair = |current, chosen| Selection { current, chosen };
    let v = Version::new;
    for text in [
        "v0.1.1",
        "0.1",
        "0.1.1.0",
        "0.1.1-beta",
        "0.01.1",
        "",
        "0.1.99999999999999999999",
    ] {
        let result = signed(versioned(text));
        assert_eq!(result, Err(ManifestError::Field("version")), "{text}");
    }
    // Windows Installer 的上限，恰好等於仍可接受。
    let limit = v(255, 255, 65_535);
    let accepted = signed_for(versioned("255.255.65535"), pair(v(0, 1, 0), limit)).unwrap();
    assert_eq!(accepted.asset(), "FolderHelm-255.255.65535-x64.msi");
    for (text, chosen) in [
        ("256.0.0", v(256, 0, 0)),
        ("1.256.0", v(1, 256, 0)),
        ("1.0.65536", v(1, 0, 65_536)),
    ] {
        let result = signed_for(versioned(text), pair(v(0, 1, 0), chosen));
        assert_eq!(result, Err(ManifestError::Field("version")), "{text}");
    }
    // 簽章有效但不是使用者選的那一版，新舊都一樣。
    for text in ["0.1.0", "0.1.2", "0.2.0"] {
        assert_eq!(signed(versioned(text)), Err(ManifestError::NotChosen));
    }
    // 同版與降版，即使被選擇也不接受。
    for current in [v(0, 1, 1), v(0, 1, 2), v(0, 1, 10), v(1, 0, 0)] {
        let result = signed_for(MANIFEST, pair(current, v(0, 1, 1)));
        assert_eq!(result, Err(ManifestError::NotNewer), "{current}");
    }
    let result = signed_for(versioned("0.1.10"), pair(v(0, 1, 9), v(0, 1, 10)));
    assert!(result.is_ok());
}

fn abc() -> VerifiedManifest {
    signed(MANIFEST).unwrap()
}

/// 依序回傳預備的片段；用完後視為結尾，並記錄被讀走的位元組數。
#[derive(Debug)]
struct Pieces {
    pieces: Vec<io::Result<Vec<u8>>>,
    read: usize,
}

impl Pieces {
    fn new(pieces: impl IntoIterator<Item = io::Result<Vec<u8>>>) -> Self {
        let mut pieces: Vec<_> = pieces.into_iter().collect();
        pieces.reverse();
        Self { pieces, read: 0 }
    }
}

impl Read for Pieces {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(piece) = self.pieces.pop() else {
            return Ok(0);
        };
        let mut piece = piece?;
        let count = piece.len().min(buffer.len());
        buffer[..count].copy_from_slice(&piece[..count]);
        self.read += count;
        if count < piece.len() {
            self.pieces.push(Ok(piece.split_off(count)));
        }
        Ok(count)
    }
}

#[test]
fn accepts_the_exact_package_in_any_split() {
    let manifest = abc();
    let whole = verify_package(&manifest, &b"abc"[..]).unwrap();
    assert_eq!(whole.manifest(), &manifest);

    let piece = |bytes: &[u8]| Ok(bytes.to_vec());
    let interrupted = || Err(io::ErrorKind::Interrupted.into());
    for pieces in [
        vec![piece(b"a"), piece(b"b"), piece(b"c")],
        vec![piece(b"ab"), piece(b"c")],
        vec![
            interrupted(),
            piece(b"a"),
            interrupted(),
            piece(b"bc"),
            interrupted(),
        ],
    ] {
        let mut reader = Pieces::new(pieces);
        verify_package(&manifest, &mut reader).unwrap();
        assert_eq!(reader.read, 3);
    }
}

#[test]
fn rejects_wrong_packages_with_distinct_errors() {
    let manifest = abc();
    let check = |bytes: &[u8]| verify_package(&manifest, bytes).unwrap_err();
    assert!(matches!(check(b""), PackageError::Truncated { actual: 0 }));
    assert!(matches!(
        check(b"ab"),
        PackageError::Truncated { actual: 2 }
    ));
    assert!(matches!(check(b"abd"), PackageError::DigestMismatch));
    assert!(matches!(check(b"abcd"), PackageError::TooLong));

    let failure = || Err(io::Error::other("測試用讀取錯誤"));
    // 內容讀完後、確認結尾時出錯，同樣不能算通過。
    for pieces in [
        vec![failure()],
        vec![Ok(b"ab".to_vec()), failure()],
        vec![Ok(b"abc".to_vec()), failure()],
    ] {
        let error = verify_package(&manifest, Pieces::new(pieces)).unwrap_err();
        assert!(matches!(&error, PackageError::Read(_)), "{error:?}");
        assert!(error.to_string().contains("測試用讀取錯誤"));
    }
}

#[test]
fn reads_at_most_one_byte_past_the_declared_size() {
    let manifest = abc();
    let mut reader = Pieces::new([Ok(vec![b'a'; 1_000_000])]);
    let result = verify_package(&manifest, &mut reader);
    assert!(matches!(result, Err(PackageError::TooLong)));
    drop(result);
    assert_eq!(reader.read, 4);
}

/// 不佔記憶體的長資料，並記錄單次要求的最大長度。
struct Zeros {
    left: u64,
    largest_request: usize,
}

impl Read for Zeros {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.largest_request = self.largest_request.max(buffer.len());
        let count = buffer.len().min(usize::try_from(self.left).unwrap());
        buffer[..count].fill(0);
        self.left -= count as u64;
        Ok(count)
    }
}

/// 一百萬個零位元組的 SHA-256，由 Node.js 與 Python 各自算出。
const MILLION_ZEROS: &str = "d29751f2649b32ff572b5e0a9f541ea660a50f94ff0beedfb0b692b924cc8025";

#[test]
fn large_packages_use_a_fixed_buffer() {
    let text = with(r#""size":3"#, r#""size":1000000"#).replace(ABC, MILLION_ZEROS);
    let manifest = signed(text).unwrap();
    let zeros = |left| Zeros {
        left,
        largest_request: 0,
    };
    let package = verify_package(&manifest, zeros(1_000_000)).unwrap();
    assert!(package.into_inner().largest_request <= 64 * 1024);
    let short = verify_package(&manifest, zeros(999_999));
    assert!(matches!(
        short,
        Err(PackageError::Truncated { actual: 999_999 })
    ));
    let long = verify_package(&manifest, zeros(1_000_001));
    assert!(matches!(long, Err(PackageError::TooLong)));
}

#[test]
fn verified_package_keeps_the_same_open_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("update verify");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("樣本.bin");
    fs::write(&path, "abc").unwrap();

    // 只分享讀取權：持有期間，其他程式不能寫入、改名或刪除。
    let share_read = 1;
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(share_read)
        .open(&path)
        .unwrap();
    let package = verify_package(&abc(), file).unwrap();
    assert!(fs::write(&path, "abd").is_err());
    assert!(fs::rename(&path, folder.join("換掉.bin")).is_err());
    assert!(fs::remove_file(&path).is_err());

    let mut file = package.into_inner();
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut content = String::new();
    file.read_to_string(&mut content).unwrap();
    assert_eq!(content, "abc");
    drop(file);
    fs::remove_file(&path).unwrap();
}

/// 通用的串流入口只保證「目前位置到結尾」這一段。位置移動後不一定會失敗：
/// 剩下的內容剛好正確時就會通過，因此不能用來判斷整個檔案。
#[test]
fn stream_verification_covers_only_the_remaining_bytes() {
    let at_one = |bytes: &'static [u8]| {
        let mut moved = Cursor::new(bytes);
        moved.set_position(1);
        moved
    };
    let result = verify_package(&abc(), at_one(b"abc"));
    assert!(matches!(result, Err(PackageError::Truncated { actual: 2 })));
    assert!(verify_package(&abc(), at_one(b"Xabc")).is_ok());
}

#[test]
fn whole_file_verification_ignores_the_current_position() {
    for position in [0, 1, 3, 99] {
        let check = |bytes: &[u8]| {
            let mut source = Cursor::new(bytes.to_vec());
            source.set_position(position);
            VerifiedPackage::from_start(&abc(), source)
        };
        assert_eq!(check(b"abc").unwrap().into_inner().into_inner(), b"abc");
        assert!(matches!(check(b"Xabc"), Err(PackageError::TooLong)));
        assert!(matches!(check(b"abcd"), Err(PackageError::TooLong)));
        assert!(matches!(check(b"abd"), Err(PackageError::DigestMismatch)));
        let short = check(b"ab");
        assert!(matches!(short, Err(PackageError::Truncated { actual: 2 })));
        let empty = check(b"");
        assert!(matches!(empty, Err(PackageError::Truncated { actual: 0 })));
    }
}
