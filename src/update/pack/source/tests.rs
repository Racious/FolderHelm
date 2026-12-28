use super::*;
use crate::update::{
    download::tests::{Server, moved, ok, status},
    pack::trust::{CHANNEL, signed_message},
};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

const NEXT: Version = Version::new(1, 2, 3);
const REDIRECT: &str =
    "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sp=r";
fn release() -> Response {
    let body = serde_json::json!({"tag_name":format!("v{NEXT}"),"body":"UNSIGNED","draft":false,"prerelease":false});
    Response {
        status: 200,
        body: body.to_string().into_bytes(),
    }
}

struct Fixture {
    feed: Vec<u8>,
    sig: [u8; 64],
    key: [u8; 32],
    package: Vec<u8>,
}
impl Fixture {
    fn new(v: Version) -> Self {
        let xml = format!(
            "<package><metadata><id>FolderHelm</id><version>{v}</version><channel>win</channel><mainExe>folderhelm.exe</mainExe><os>win</os><machineArchitecture>x64</machineArchitecture></metadata></package>"
        );
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in [
            ("FolderHelm.nuspec", xml.as_str()),
            ("lib/app/sq.version", xml.as_str()),
            ("lib/app/folderhelm.exe", "fixture"),
        ] {
            z.start_file(name, SimpleFileOptions::default()).unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        let package = z.finish().unwrap().into_inner();
        let feed = serde_json::json!({"Assets":[{
            "PackageId":"FolderHelm","Version":v.to_string(),"Type":"Full",
            "FileName":format!("FolderHelm-{v}-full.nupkg"),"SHA1":"",
            "SHA256":format!("{:x}",Sha256::digest(&package)), "Size":package.len(),
            "NotesMarkdown":"已驗證說明","NotesHTML":""
        }]})
        .to_string()
        .into_bytes();
        let test = SigningKey::from_bytes(&[7; 32]);
        let sig = test.sign(&signed_message(CHANNEL, &feed)).to_bytes();
        Self {
            feed,
            sig,
            package,
            key: test.verifying_key().to_bytes(),
        }
    }
    fn network<'a>(&'a self, server: &'a Server) -> Network<'a> {
        Network {
            origin: server,
            key: &self.key,
        }
    }
}

#[test]
fn real_http_redirects_signed_notes_and_full_package() {
    let f = Fixture::new(NEXT);
    let server = Server::new(vec![
        moved(REDIRECT),
        ok(&f.feed),
        moved(REDIRECT),
        ok(f.sig),
        ok(&f.feed),
        ok(f.sig),
        moved(REDIRECT),
        ok(&f.package),
    ]);
    let source = f.network(&server);
    let response = source.latest(release());
    let Outcome::Available(r) = evaluate(response, Version::current()).unwrap() else {
        panic!("expected update")
    };
    assert_eq!(r.notes, "已驗證說明");
    assert_eq!(r.version, NEXT);
    let mut progress = Vec::new();
    let (_, pkg) = source
        .download(r.version, &Cancellation::default(), &mut |p| {
            progress.push(p)
        })
        .unwrap();
    assert_eq!(pkg.content(), f.package);
    assert_eq!(progress.last(), Some(&Progress::Verifying));
    let paths = server.paths();
    assert_eq!(paths.len(), 8);
    assert_eq!(
        paths[0],
        "/Racious/FolderHelm/releases/download/v1.2.3/releases.win.json"
    );
    assert_eq!(paths[2], format!("{}.sig", paths[0]));
    assert_eq!(
        paths[6],
        "/Racious/FolderHelm/releases/download/v1.2.3/FolderHelm-1.2.3-full.nupkg"
    );
}

#[test]
fn invalid_signature_key_version_size_and_redirect_are_rejected() {
    let f = Fixture::new(NEXT);
    let other = Fixture::new(Version::new(1, 2, 4));
    for (replies, expected) in [
        (vec![ok(&f.feed), ok([0; 64])], CheckError::Malformed),
        (vec![ok(&other.feed), ok(other.sig)], CheckError::Malformed),
        (vec![ok(&f.feed), ok([0; 65])], CheckError::TooLarge),
        (
            vec![moved("https://example.org/asset")],
            CheckError::Redirected,
        ),
        (vec![status(429)], CheckError::RateLimited),
        (vec![ok(&f.feed), status(503)], CheckError::Status(503)),
    ] {
        assert_eq!(
            f.network(&Server::new(replies))
                .latest(release())
                .unwrap_err(),
            expected
        );
    }
    let server = Server::new(vec![ok(&f.feed), ok(f.sig)]);
    let real_key = Network {
        origin: &server,
        key: &PUBLIC_KEY,
    };
    assert_eq!(
        real_key.latest(release()).unwrap_err(),
        CheckError::Malformed
    );
    for error in [
        CheckError::Offline,
        CheckError::Timeout,
        CheckError::InsecureConnection,
    ] {
        assert_eq!(
            check_error(DownloadError::Connection(error.clone()).into()),
            error
        );
    }
}

#[test]
fn oversized_changed_and_cancelled_packages_never_reach_staging() {
    let f = Fixture::new(NEXT);
    let mut too_big = f.package.clone();
    too_big.push(0);
    let mut changed = f.package.clone();
    changed[0] ^= 1;
    for (body, cancel) in [
        (too_big, false),
        (changed, false),
        (f.package.clone(), true),
    ] {
        let server = Server::new(vec![ok(&f.feed), ok(f.sig), ok(body)]);
        let c = Cancellation::default();
        let result = f.network(&server).download(NEXT, &c, &mut |p| {
            if cancel && matches!(p,Progress::Downloading{received,..} if received>0) {
                c.cancel()
            }
        });
        assert!(result.is_err());
        assert_eq!(c.is_cancelled(), cancel);
    }
    let server = Server::new(vec![]);
    let c = Cancellation::default();
    c.cancel();
    assert!(f.network(&server).download(NEXT, &c, &mut |_| {}).is_err());
    assert!(server.paths().is_empty());
}
