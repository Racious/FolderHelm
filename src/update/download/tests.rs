//! 真實的 WinHTTP 連線，但只連到本機迴路上的臨時伺服器；檔案都在 `target/tmp`。
//! 轉址目的地照正式規則解讀後，才改接到迴路伺服器。

use std::{
    cell::RefCell, fs, io::Read, net::TcpListener, os::windows::fs::OpenOptionsExt, path::PathBuf,
    sync::Mutex, thread,
};

use super::*;
use crate::update::{
    http::Target,
    staging::tests::{MANIFEST, Root, SELECTION, public_key, signature},
};
use origin::{MAX_REDIRECTS, Place, redirect};

const OFFICIAL: &str = "/Racious/FolderHelm/releases/download/v0.1.1/";
const ASSET: &str =
    "/github-production-release-asset/212613049/6460b392-4bbe-4ca3-91b4-37c18899b4e0";
const QUERY: &str = "?sp=r&sig=SECRET%2Btoken%3D&rscd=attachment%3B+filename%3Da.msi";

/// 依序送出的片段，每段之前先等待。
pub(in crate::update) type Reply = Vec<(Duration, Vec<u8>)>;

fn raw(text: impl AsRef<[u8]>) -> Reply {
    vec![(Duration::ZERO, text.as_ref().to_vec())]
}

pub(in crate::update) fn ok(body: impl AsRef<[u8]>) -> Reply {
    let body = body.as_ref();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    raw([head.as_bytes(), body].concat())
}

/// 不宣告長度，以關閉連線表示結束。
fn unsized_ok(body: impl AsRef<[u8]>) -> Reply {
    let head = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
    raw([head, body.as_ref()].concat())
}

pub(in crate::update) fn status(code: u16) -> Reply {
    raw(format!(
        "HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ))
}

pub(in crate::update) fn moved(to: &str) -> Reply {
    raw(format!(
        "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ))
}

/// 依序以準備好的內容回應每次連線，並記下收到的請求。
pub(in crate::update) struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    /// 程式以為自己連到的主機與路徑。
    places: RefCell<Vec<(&'static str, String)>>,
}

impl Server {
    pub(in crate::update) fn new(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        // 不等待執行緒結束；沒用完的回應會隨測試程式離開。
        thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8];
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8(request).unwrap());
                for (wait, bytes) in reply {
                    thread::sleep(wait);
                    if stream.write_all(&bytes).is_err() {
                        break;
                    }
                }
            }
        });
        Self {
            port,
            requests,
            places: RefCell::default(),
        }
    }

    /// 正確的清單與簽章，之後接續其他回應。
    fn with_package(replies: Vec<Reply>) -> Self {
        let documents = [ok(MANIFEST), ok(signature())];
        Self::new(documents.into_iter().chain(replies).collect())
    }

    pub(in crate::update) fn paths(&self) -> Vec<String> {
        self.places
            .borrow()
            .iter()
            .map(|(_, path)| path.clone())
            .collect()
    }
}

impl Origin for Server {
    fn open(&self, place: &Place, step_timeout: Duration) -> Result<Exchange, CheckError> {
        self.places
            .borrow_mut()
            .push((place.host, place.path.clone()));
        Exchange::open(&Target {
            host: "127.0.0.1",
            port: self.port,
            path: &place.path,
            headers: origin::HEADERS,
            secure: false,
            step_timeout,
        })
    }
}

/// 一次測試下載的條件，預設全部正確。
struct Attempt<'a> {
    server: &'a Server,
    root: &'a Root,
    key: Option<Vec<u8>>,
    selection: Selection,
    limits: Limits,
    cancellation: Cancellation,
}

impl<'a> Attempt<'a> {
    fn new(server: &'a Server, root: &'a Root) -> Self {
        Self {
            server,
            root,
            key: Some(public_key()),
            selection: SELECTION,
            limits: Limits {
                step: Duration::from_secs(5),
                documents: Duration::from_secs(20),
                package: Duration::from_secs(20),
            },
            cancellation: Cancellation::default(),
        }
    }

    fn run(self) -> Result<ReadyPackage, Failure> {
        self.run_with(&mut |_| {})
    }

    fn run_with(self, progress: &mut dyn FnMut(Progress)) -> Result<ReadyPackage, Failure> {
        let job = Job {
            origin: self.server,
            trusted_key: self.key.as_deref(),
            root: &self.root.0,
            selection: self.selection,
            limits: self.limits,
            cancellation: &self.cancellation,
        };
        job.run(progress)
    }
}

/// 失敗後專用資料夾沒有留下檔案，也沒有未清除的紀錄。
fn failed(result: Result<ReadyPackage, Failure>, root: &Root) -> DownloadError {
    let failure = result.unwrap_err();
    assert_eq!(failure.leftover, None);
    assert_eq!(root.files().unwrap_or_default(), Vec::<String>::new());
    failure.reason
}

#[test]
fn downloads_the_signed_package_from_the_official_release() {
    let root = Root::new();
    let server = Server::with_package(vec![ok("abc")]);
    let mut steps = Vec::new();
    let package = Attempt::new(&server, &root)
        .run_with(&mut |step| steps.push(step))
        .unwrap();

    assert_eq!(package.version(), Version::new(0, 1, 1));
    assert_eq!(package.manifest().asset(), "FolderHelm-0.1.1-x64.msi");
    assert_eq!(fs::read(package.path()).unwrap(), b"abc");
    assert!(fs::write(package.path(), "abd").is_err());
    let name = package.path().file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("FolderHelm-0.1.1-x64-") && name.ends_with(".msi"));
    assert_eq!(package.path().parent().unwrap(), root.updates());
    assert_eq!(
        steps,
        [
            Progress::CheckingManifest,
            Progress::Downloading {
                received: 0,
                total: 3
            },
            Progress::Downloading {
                received: 3,
                total: 3
            },
            Progress::Verifying,
        ]
    );
    let names = [
        "FolderHelm-update.json",
        "FolderHelm-update.json.sig",
        "FolderHelm-0.1.1-x64.msi",
    ];
    let expected = names.map(|name| ("github.com", format!("{OFFICIAL}{name}")));
    assert_eq!(*server.places.borrow(), expected);

    // 除了必要標頭，不送出 Cookie、登入資料或本機資訊。
    for (request, name) in server.requests.lock().unwrap().iter().zip(names) {
        let mut lines: Vec<_> = request.trim_end().split("\r\n").collect();
        assert_eq!(lines.remove(0), format!("GET {OFFICIAL}{name} HTTP/1.1"));
        lines.sort();
        assert_eq!(
            lines,
            [
                "Accept: application/octet-stream".to_string(),
                "Connection: Keep-Alive".into(),
                format!("Host: 127.0.0.1:{}", server.port),
                format!("User-Agent: FolderHelm/{}", env!("CARGO_PKG_VERSION")),
            ]
        );
    }
    package.discard().unwrap();
    assert_eq!(root.files().unwrap(), Vec::<String>::new());
}

#[test]
fn follows_official_asset_redirects_up_to_the_limit() {
    let to = format!("https://release-assets.githubusercontent.com{ASSET}{QUERY}");
    let chain = |count: usize, last: Reply| {
        let mut replies = vec![moved(&to); count];
        replies.push(last);
        replies
    };
    let root = Root::new();
    let replies = [
        chain(1, ok(MANIFEST)),
        chain(1, ok(signature())),
        chain(MAX_REDIRECTS, ok("abc")),
    ];
    let server = Server::new(replies.concat());
    let package = Attempt::new(&server, &root).run().unwrap();
    assert_eq!(fs::read(package.path()).unwrap(), b"abc");
    package.discard().unwrap();
    let places = server.places.borrow();
    assert_eq!(places.len(), 2 + 2 + 4);
    assert_eq!(
        places[1],
        (
            "release-assets.githubusercontent.com",
            format!("{ASSET}{QUERY}")
        )
    );

    // 第四次轉址就停止，不再連線。
    let server = Server::with_package(chain(MAX_REDIRECTS + 1, ok("abc")));
    let error = failed(Attempt::new(&server, &root).run(), &root);
    assert!(matches!(
        error,
        DownloadError::Connection(CheckError::Redirected)
    ));
    assert_eq!(server.places.borrow().len(), 2 + 4);
}

#[test]
fn accepts_only_official_asset_locations() {
    let host = "release-assets.githubusercontent.com";
    for (location, path) in [
        (
            format!("https://{host}{ASSET}{QUERY}"),
            format!("{ASSET}{QUERY}"),
        ),
        (format!("https://{host}:443{ASSET}"), ASSET.into()),
        (
            format!("https://RELEASE-ASSETS.githubusercontent.com{ASSET}"),
            ASSET.into(),
        ),
    ] {
        let place = redirect(&location).unwrap();
        assert_eq!((place.host, place.path), (host, path));
    }
    for location in [
        String::new(),
        // 協定、連接埠與登入資料
        format!("http://{host}{ASSET}"),
        format!("ftp://{host}{ASSET}"),
        format!("//{host}{ASSET}"),
        format!("https:/{host}{ASSET}"),
        format!("https://{host}:80{ASSET}"),
        format!("https://{host}:4430{ASSET}"),
        format!("https://{host}:443:443{ASSET}"),
        format!("https://{host}:{ASSET}"),
        format!("https://user@{host}{ASSET}"),
        format!("https://user:pass@{host}{ASSET}"),
        format!("https://{host}@evil.example{ASSET}"),
        format!("https://{host}\\@evil.example{ASSET}"),
        // 相似或其他主機
        format!("https://github.com{ASSET}"),
        format!("https://objects.githubusercontent.com{ASSET}"),
        format!("https://evil-{host}{ASSET}"),
        format!("https://{host}.evil.example{ASSET}"),
        format!("https://{host}.{ASSET}"),
        format!("https://evil.example/{host}{ASSET}"),
        format!("https://release-assets.githubusercontent.com。evil.example{ASSET}"),
        format!("https://rеlease-assets.githubusercontent.com{ASSET}"),
        format!("https://127.0.0.1{ASSET}"),
        // 路徑與查詢字串
        format!("https://{host}"),
        format!("https://{host}?{ASSET}"),
        format!("https://{host}/"),
        format!("https://{host}/github-production-release-asset/"),
        format!("https://{host}/github-production-release-asset-x/1/2"),
        format!("https://{host}/other/1/2"),
        format!("https://{host}/github-production-release-asset/../other"),
        format!("https://{host}/github-production-release-asset/%2e%2e/other"),
        format!("https://{host}/github-production-release-asset//1"),
        format!("https://{host}/github-production-release-asset/1\\2"),
        format!("https://{host}{ASSET}#x"),
        format!("https://{host}{ASSET}?a#x"),
        format!("https://{host}{ASSET}?a b"),
        format!("https://{host}{ASSET}?a\r\nX: y"),
        format!("https://{host}{ASSET}?中"),
        format!(" https://{host}{ASSET}"),
        "/relative/path".into(),
    ] {
        assert!(redirect(&location).is_none(), "{location:?}");
    }
}

#[test]
fn forbidden_redirects_are_never_contacted() {
    let root = Root::new();
    let long = format!(
        "https://release-assets.githubusercontent.com{ASSET}?{}",
        "a".repeat(9000)
    );
    for to in [
        "http://127.0.0.1/evil",
        "https://evil.example/x",
        "/x",
        &long,
    ] {
        let server = Server::new(vec![moved(to), ok(MANIFEST)]);
        let error = failed(Attempt::new(&server, &root).run(), &root);
        assert!(matches!(
            error,
            DownloadError::Connection(CheckError::Redirected)
        ));
        assert_eq!(
            server.paths(),
            [format!("{OFFICIAL}FolderHelm-update.json")]
        );
    }
    let missing = raw("HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let server = Server::new(vec![missing]);
    let error = failed(Attempt::new(&server, &root).run(), &root);
    assert!(matches!(
        error,
        DownloadError::Connection(CheckError::Redirected)
    ));
}

/// 不該連線的情況：連一次請求都沒有，也不建立資料夾。
#[test]
fn stops_before_connecting_without_a_key_or_a_newer_version() {
    let current = SELECTION.current;
    let older = Version::new(0, 0, 9);
    type Change = fn(&mut Attempt);
    let cases: [(Change, ManifestError); 5] = [
        (|a| a.key = None, ManifestError::MissingKey),
        (|a| a.key = Some(vec![1; 31]), ManifestError::UnusableKey),
        (|a| a.key = Some(vec![0; 32]), ManifestError::UnusableKey),
        (
            |a| a.selection.chosen = a.selection.current,
            ManifestError::NotNewer,
        ),
        (
            |a| a.selection.chosen = Version::new(0, 0, 9),
            ManifestError::NotNewer,
        ),
    ];
    assert!(older < current);
    for (change, expected) in cases {
        let root = Root::new();
        let server = Server::new(vec![]);
        let mut attempt = Attempt::new(&server, &root);
        change(&mut attempt);
        let error = failed(attempt.run(), &root);
        assert!(matches!(&error, DownloadError::Manifest(actual) if *actual == expected));
        assert!(server.places.borrow().is_empty());
        assert!(!root.0.join("FolderHelm").exists());
    }
}

/// 清單有任何問題時，不下載套件，也不建立資料夾。
#[test]
fn package_is_not_requested_until_the_manifest_is_verified() {
    let changed = MANIFEST.replace("\"size\":3", "\"size\":4");
    assert_ne!(changed, MANIFEST);
    let mut wrong = signature();
    wrong[0] ^= 1;
    let over = "a".repeat(MAX_MANIFEST_SIZE + 1);
    let short = signature()[..63].to_vec();
    let long = [signature(), vec![0]].concat();
    let cases = [
        (
            ok(&changed),
            ok(signature()),
            ManifestError::SignatureMismatch,
        ),
        (ok(MANIFEST), ok(&wrong), ManifestError::SignatureMismatch),
        (ok(MANIFEST), ok(&short), ManifestError::SignatureLength),
        (ok(MANIFEST), ok(&long), ManifestError::SignatureLength),
        (
            ok(MANIFEST),
            unsized_ok(&long),
            ManifestError::SignatureLength,
        ),
        (ok(MANIFEST), ok(""), ManifestError::SignatureLength),
        (ok(&over), ok(signature()), ManifestError::TooLarge),
        (unsized_ok(&over), ok(signature()), ManifestError::TooLarge),
        (
            unsized_ok("a".repeat(MAX_MANIFEST_SIZE)),
            ok(signature()),
            ManifestError::SignatureMismatch,
        ),
    ];
    for (manifest, signature, expected) in cases {
        let root = Root::new();
        let server = Server::new(vec![manifest, signature, ok("abc")]);
        let error = failed(Attempt::new(&server, &root).run(), &root);
        assert!(
            matches!(&error, DownloadError::Manifest(actual) if *actual == expected),
            "{expected:?} {error:?}"
        );
        assert!(server.paths().iter().all(|path| !path.ends_with(".msi")));
        assert!(!root.0.join("FolderHelm").exists());
    }

    // 清單與簽章都正確，但不是使用者選定的版本。
    let root = Root::new();
    let server = Server::with_package(vec![ok("abc")]);
    let mut attempt = Attempt::new(&server, &root);
    attempt.selection.chosen = Version::new(0, 1, 2);
    let error = failed(attempt.run(), &root);
    assert!(matches!(
        error,
        DownloadError::Manifest(ManifestError::NotChosen)
    ));
    assert_eq!(
        server.paths()[0],
        "/Racious/FolderHelm/releases/download/v0.1.2/FolderHelm-update.json"
    );
    assert_eq!(server.paths().len(), 2);
}

#[test]
fn only_a_complete_success_response_is_accepted() {
    let root = Root::new();
    for (code, expected) in [
        (201, CheckError::Status(201)),
        (204, CheckError::Status(204)),
        (206, CheckError::Status(206)),
        (300, CheckError::Status(300)),
        (304, CheckError::Status(304)),
        (401, CheckError::Status(401)),
        (403, CheckError::RateLimited),
        (404, CheckError::Status(404)),
        (407, CheckError::Status(407)),
        (429, CheckError::RateLimited),
        (500, CheckError::Status(500)),
    ] {
        let server = Server::with_package(vec![status(code)]);
        let error = failed(Attempt::new(&server, &root).run(), &root);
        assert!(
            matches!(&error, DownloadError::Connection(actual) if *actual == expected),
            "{code} {error:?}"
        );
        assert_eq!(server.places.borrow().len(), 3, "{code}");
    }
}

#[test]
fn package_length_is_counted_not_trusted() {
    let root = Root::new();
    let declared = |length: &str, body: &str| {
        raw(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        ))
    };
    let chunked = |body: &str| {
        raw(format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{body}"
        ))
    };
    let split = || {
        let head = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        let wait = Duration::from_millis(60);
        vec![
            (Duration::ZERO, head),
            (wait, b"a".to_vec()),
            (wait, b"b".to_vec()),
            (wait, b"c".to_vec()),
        ]
    };
    for reply in [
        unsized_ok("abc"),
        split(),
        chunked("1\r\na\r\n2\r\nbc\r\n0\r\n\r\n"),
    ] {
        let server = Server::with_package(vec![reply]);
        let package = Attempt::new(&server, &root).run().unwrap();
        assert_eq!(fs::read(package.path()).unwrap(), b"abc");
        package.discard().unwrap();
    }

    for (name, reply) in [
        ("空", ok("")),
        ("ab", ok("ab")),
        ("abd", ok("abd")),
        ("abcd", ok("abcd")),
        ("Xabc", ok("Xabc")),
        ("無長度的空內容", unsized_ok("")),
        ("無長度 ab", unsized_ok("ab")),
        ("無長度 abd", unsized_ok("abd")),
        ("無長度 abcd", unsized_ok("abcd")),
        ("無長度 Xabc", unsized_ok("Xabc")),
        ("宣告較長", declared("4", "abc")),
        ("宣告極長", declared("99999999999999999999", "abc")),
        ("宣告較短", declared("2", "abc")),
        ("中途斷線", declared("3", "ab")),
        ("分段超長", chunked("4\r\nabcd\r\n0\r\n\r\n")),
        ("分段中斷", chunked("3\r\nab")),
    ] {
        let server = Server::with_package(vec![reply]);
        let error = failed(Attempt::new(&server, &root).run(), &root);
        assert!(
            matches!(
                error,
                DownloadError::Package(_) | DownloadError::Connection(_)
            ),
            "{name} {error:?}"
        );
    }
}

#[test]
fn an_endless_response_stops_after_one_extra_byte() {
    let root = Root::new();
    let head = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
    let mut reply = vec![(Duration::ZERO, head)];
    reply.extend(vec![(Duration::ZERO, vec![b'a'; 1 << 20]); 64]);
    let server = Server::with_package(vec![reply]);
    let mut most = 0;
    let result = Attempt::new(&server, &root).run_with(&mut |step| {
        if let Progress::Downloading { received, .. } = step {
            most = received;
        }
    });
    let error = failed(result, &root);
    assert!(matches!(
        error,
        DownloadError::Package(PackageError::TooLong)
    ));
    assert!(most <= 3);
}

/// 先送出標頭與第一個位元組，之後每隔一段時間才送一個。
fn drip(gap: Duration, count: usize) -> Reply {
    let head = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\na".to_vec();
    let mut reply = vec![(Duration::ZERO, head)];
    reply.extend(vec![(gap, b"b".to_vec()); count]);
    reply
}

/// 套件大小為一百萬的清單，讓慢速連線有足夠的內容可等。
fn large() -> (Vec<u8>, Vec<Reply>) {
    use ed25519_dalek::{Signer, SigningKey};
    let key = SigningKey::from_bytes(&[7; 32]);
    let manifest = MANIFEST.replace("\"size\":3", "\"size\":1000000");
    let signature = key.sign(manifest.as_bytes()).to_bytes();
    let public = key.verifying_key().to_bytes().to_vec();
    (public, vec![ok(manifest), ok(signature)])
}

#[test]
fn slow_transfers_stop_at_the_total_limit() {
    let root = Root::new();
    // 每次等待都很短，因此只有總期限能擋下。
    let (key, mut replies) = large();
    replies.push(drip(Duration::from_millis(100), 300));
    let server = Server::new(replies);
    let mut attempt = Attempt::new(&server, &root);
    attempt.key = Some(key);
    attempt.limits.package = Duration::from_millis(800);
    let started = Instant::now();
    let error = failed(attempt.run(), &root);
    assert!(matches!(
        error,
        DownloadError::Connection(CheckError::Timeout)
    ));
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "等了 {elapsed:?}");

    // 清單階段另有自己的期限。
    let server = Server::new(vec![drip(Duration::from_millis(100), 300)]);
    let mut attempt = Attempt::new(&server, &root);
    attempt.limits.documents = Duration::from_millis(500);
    let error = failed(attempt.run(), &root);
    assert!(matches!(
        error,
        DownloadError::Connection(CheckError::Timeout)
    ));
}

#[test]
fn stalled_transfers_time_out() {
    let root = Root::new();
    let (key, mut replies) = large();
    replies.push(drip(Duration::from_secs(60), 1));
    let server = Server::new(replies);
    let mut attempt = Attempt::new(&server, &root);
    attempt.key = Some(key);
    attempt.limits.step = Duration::from_millis(500);
    let started = Instant::now();
    let error = failed(attempt.run(), &root);
    assert!(matches!(
        error,
        DownloadError::Connection(CheckError::Timeout)
    ));
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(12), "等了 {elapsed:?}");
}

#[test]
fn cancellation_stops_every_stage() {
    // 開始之前
    let root = Root::new();
    let server = Server::with_package(vec![ok("abc")]);
    let attempt = Attempt::new(&server, &root);
    attempt.cancellation.cancel();
    let error = failed(attempt.run(), &root);
    assert!(matches!(error, DownloadError::Cancelled));
    assert!(server.places.borrow().is_empty());

    // 開始下載、下載完成與重驗之前
    for at in [
        Progress::Downloading {
            received: 0,
            total: 3,
        },
        Progress::Downloading {
            received: 3,
            total: 3,
        },
        Progress::Verifying,
    ] {
        let server = Server::with_package(vec![ok("abc")]);
        let attempt = Attempt::new(&server, &root);
        let cancellation = attempt.cancellation.clone();
        let result = attempt.run_with(&mut |step| {
            if step == at {
                cancellation.cancel();
            }
        });
        assert!(
            matches!(failed(result, &root), DownloadError::Cancelled),
            "{at:?}"
        );
    }

    // 由其他執行緒在慢速下載途中取消
    let (key, mut replies) = large();
    replies.push(drip(Duration::from_millis(100), 300));
    let server = Server::new(replies);
    let mut attempt = Attempt::new(&server, &root);
    attempt.key = Some(key);
    let cancellation = attempt.cancellation.clone();
    let started = Instant::now();
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        cancellation.cancel();
    });
    let error = failed(attempt.run(), &root);
    canceller.join().unwrap();
    assert!(matches!(error, DownloadError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_failed_download_can_be_retried() {
    let root = Root::new();
    let server = Server::with_package(vec![ok("abd")]);
    let error = failed(Attempt::new(&server, &root).run(), &root);
    assert!(matches!(
        error,
        DownloadError::Package(PackageError::DigestMismatch)
    ));
    let fetch = || {
        let server = Server::with_package(vec![ok("abc")]);
        Attempt::new(&server, &root).run().unwrap()
    };
    // 前一個套件還在使用時，再次下載會得到另一個檔案。
    let (first, second) = (fetch(), fetch());
    assert_ne!(first.path(), second.path());
    assert_ne!(first.identity(), second.identity());
    first.discard().unwrap();
    assert_eq!(fs::read(second.path()).unwrap(), b"abc");
    second.discard().unwrap();
}

/// 專用資料夾中唯一的檔案。
fn only_file(root: &Root) -> PathBuf {
    let files = root.files().unwrap();
    assert_eq!(files.len(), 1, "{files:?}");
    root.updates().join(&files[0])
}

#[test]
fn write_failures_deliver_nothing() {
    let root = Root::new();
    // 其他程式鎖住檔案內容，讓真實的寫入失敗。
    let server = Server::with_package(vec![ok("abc")]);
    let mut holder = None;
    let result = Attempt::new(&server, &root).run_with(&mut |step| {
        if matches!(step, Progress::Downloading { received: 0, .. }) {
            let file = fs::File::open(only_file(&root)).unwrap();
            file.lock().unwrap();
            holder = Some(file);
        }
    });
    drop(holder);
    let error = failed(result, &root);
    assert!(
        matches!(error, DownloadError::Staging(StagingError::Io(_))),
        "{error:?}"
    );
}

#[test]
fn undeletable_files_are_reported_for_later_cleanup() {
    let root = Root::new();
    let server = Server::with_package(vec![ok("abd")]);
    let mut held = None;
    let result = Attempt::new(&server, &root).run_with(&mut |step| {
        if step == Progress::Verifying {
            let path = only_file(&root);
            let mut options = fs::OpenOptions::new();
            // 分享讀寫，但不允許刪除。
            let file = options.read(true).share_mode(1 | 2).open(&path).unwrap();
            held = Some((path, file));
        }
    });
    let failure = result.unwrap_err();
    let (path, file) = held.unwrap();
    assert_eq!(failure.leftover, Some(path.clone()));
    drop(file);
    assert!(path.exists());
}

#[test]
fn errors_never_reveal_the_signed_address() {
    let root = Root::new();
    let to = format!("https://release-assets.githubusercontent.com{ASSET}{QUERY}");
    let bad = format!("https://evil.example{ASSET}{QUERY}");
    for replies in [
        vec![moved(&to), status(500)],
        vec![moved(&to), moved(&bad)],
        vec![moved(&to), raw("garbage")],
    ] {
        let server = Server::new(replies);
        let error = failed(Attempt::new(&server, &root).run(), &root);
        for text in [format!("{error}"), format!("{error:?}")] {
            assert!(!text.contains("SECRET") && !text.contains("http"), "{text}");
        }
    }
}

/// 送出內容後，延遲一段時間才關閉連線。沒有宣告長度，因此要等到關閉才知道已結束。
fn late_end(body: impl AsRef<[u8]>, wait: Duration) -> Reply {
    let mut reply = unsized_ok(body);
    reply.push((wait, vec![]));
    reply
}

const LATE: Duration = Duration::from_millis(1350);
const SHORT: Duration = Duration::from_millis(700);

fn assert_timeout(error: DownloadError) {
    assert!(
        matches!(error, DownloadError::Connection(CheckError::Timeout)),
        "{error:?}"
    );
}

#[test]
fn documents_that_end_after_the_deadline_are_rejected() {
    let root = Root::new();
    for (replies, requests) in [
        (vec![late_end(MANIFEST, LATE)], 1),
        (vec![ok(MANIFEST), late_end(signature(), LATE)], 2),
    ] {
        // 後面的回應都正確，若沒有停下就會下載成功。
        let rest = [ok(signature()), ok("abc")];
        let rest = rest.into_iter().skip(requests - 1);
        let server = Server::new(replies.into_iter().chain(rest).collect());
        let mut attempt = Attempt::new(&server, &root);
        attempt.limits.documents = SHORT;
        assert_timeout(failed(attempt.run(), &root));
        assert_eq!(server.requests.lock().unwrap().len(), requests);
        assert!(!root.0.join("FolderHelm").exists());
    }
}

#[test]
fn a_package_that_ends_after_the_deadline_is_rejected_and_can_be_retried() {
    let root = Root::new();
    let server = Server::with_package(vec![late_end("abc", LATE)]);
    let mut attempt = Attempt::new(&server, &root);
    attempt.limits.package = SHORT;
    let mut steps = Vec::new();
    let result = attempt.run_with(&mut |step| steps.push(step));
    assert_timeout(failed(result, &root));
    assert!(!steps.contains(&Progress::Verifying));

    let server = Server::with_package(vec![ok("abc")]);
    let package = Attempt::new(&server, &root).run().unwrap();
    assert_eq!(fs::read(package.path()).unwrap(), b"abc");
    package.discard().unwrap();
}

#[test]
fn data_arriving_after_the_deadline_is_not_written() {
    let root = Root::new();
    for late in ["c", "cd"] {
        let mut reply = unsized_ok("ab");
        reply.push((LATE, late.into()));
        let server = Server::with_package(vec![reply]);
        let mut attempt = Attempt::new(&server, &root);
        attempt.limits.package = SHORT;
        let mut most = 0;
        let result = attempt.run_with(&mut |step| {
            if let Progress::Downloading { received, .. } = step {
                most = received;
            }
        });
        assert_timeout(failed(result, &root));
        assert_eq!(most, 2);
    }
}

#[test]
fn late_ends_within_the_deadline_are_accepted() {
    let root = Root::new();
    let wait = Duration::from_millis(300);
    let replies = [MANIFEST.as_bytes(), &signature(), b"abc"].map(|body| late_end(body, wait));
    let server = Server::new(replies.into());
    let package = Attempt::new(&server, &root).run().unwrap();
    assert_eq!(fs::read(package.path()).unwrap(), b"abc");
    package.discard().unwrap();
}

/// 等到伺服器收到指定數量的請求，再過一會才取消；此時程式正在等待連線結束。
fn cancel_while_waiting(server: &Server, requests: usize, cancellation: Cancellation) {
    let log = server.requests.clone();
    thread::spawn(move || {
        while log.lock().unwrap().len() < requests {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(400));
        cancellation.cancel();
    });
}

#[test]
fn cancelling_while_waiting_for_the_end_is_honoured() {
    let root = Root::new();
    let late_signature = vec![ok(MANIFEST), late_end(signature(), LATE), ok("abc")];
    let late_package = vec![ok(MANIFEST), ok(signature()), late_end("abc", LATE)];
    for (replies, requests) in [(late_signature, 2), (late_package, 3)] {
        let server = Server::new(replies);
        let attempt = Attempt::new(&server, &root);
        cancel_while_waiting(&server, requests, attempt.cancellation.clone());
        let mut steps = Vec::new();
        let result = attempt.run_with(&mut |step| steps.push(step));
        let error = failed(result, &root);
        assert!(matches!(error, DownloadError::Cancelled), "{error:?}");
        assert_eq!(server.requests.lock().unwrap().len(), requests);
        assert!(!steps.contains(&Progress::Verifying));
    }
}

/// 公鑰已內建且可用，但開關仍關閉，正式流程因此拿不到公鑰。
#[test]
fn the_production_key_is_embedded_but_not_enabled() {
    assert!(is_usable(Some(&PUBLIC_KEY)));
    assert_eq!(TRUSTED_KEY, None);
    assert!(!trust_available());
}

/// 等待期間已經取消時，回報取消，而不是之後才發生的連線錯誤。
#[test]
fn cancellation_takes_precedence_over_later_connection_errors() {
    struct Cancelling(Cancellation);
    impl Origin for Cancelling {
        fn open(&self, _: &Place, _: Duration) -> Result<Exchange, CheckError> {
            self.0.cancel();
            Err(CheckError::Offline)
        }
    }
    let root = Root::new();
    let cancellation = Cancellation::default();
    let key = public_key();
    let job = Job {
        origin: &Cancelling(cancellation.clone()),
        trusted_key: Some(&key),
        root: &root.0,
        selection: SELECTION,
        limits: LIMITS,
        cancellation: &cancellation,
    };
    let error = failed(job.run(&mut |_| {}), &root);
    assert!(matches!(error, DownloadError::Cancelled), "{error:?}");
}

#[test]
fn nothing_is_reported_after_cancelling() {
    let root = Root::new();
    let server = Server::with_package(vec![ok("abc")]);
    let attempt = Attempt::new(&server, &root);
    attempt.cancellation.cancel();
    let mut steps = Vec::new();
    let error = failed(attempt.run_with(&mut |step| steps.push(step)), &root);
    assert!(matches!(error, DownloadError::Cancelled));
    assert_eq!(steps, []);
}

/// 下載完成後程式中斷；下次啟動只靠磁碟上的紀錄，就能證明並清理。
#[test]
fn a_downloaded_package_can_be_cleaned_by_a_later_run() {
    use crate::update::cleanup::startup::tests::{clean_as_installed, last_used};

    let root = Root::new();
    let server = Server::with_package(vec![ok("abc")]);
    let package = Attempt::new(&server, &root).run().unwrap();
    let path = package.path().to_path_buf();
    drop(package);

    let now = last_used(&path) + Duration::from_secs(25 * 60 * 60);
    let clean = || clean_as_installed(&root.0, &public_key(), Version::new(0, 1, 1), now);
    let first = clean();
    assert_eq!(first.deleted, [path.file_name().unwrap()], "{first:?}");
    assert_eq!(first.deleted_bytes, 3);
    assert!(!path.exists());
    assert_eq!(clean().deleted_bytes, 0);
}

/// 紀錄寫不進去時，下載照常完成；檔案若留下就不清理。
#[test]
fn a_failed_record_does_not_stop_the_download() {
    let root = Root::new();
    let records = root.0.join(r"FolderHelm\update-records");
    fs::create_dir(root.0.join("FolderHelm")).unwrap();
    fs::write(&records, "占住位置").unwrap();
    let server = Server::with_package(vec![ok("abc")]);
    let package = Attempt::new(&server, &root).run().unwrap();
    assert_eq!(fs::read(package.path()).unwrap(), b"abc");
    package.discard().unwrap();
    assert_eq!(root.files().unwrap(), Vec::<String>::new());
    assert_eq!(fs::read(&records).unwrap(), "占住位置".as_bytes());
}
