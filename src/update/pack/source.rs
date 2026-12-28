//! 正式版只使用官方 HTTPS 附件和內建公鑰；測試在連線邊界改接迴路伺服器。
use super::{
    Cancellation, CheckError, Outcome, Progress, Response, TrustedFeed, TrustedPackage, Version,
    evaluate,
};
use crate::update::download::DownloadError;
#[cfg(not(feature = "acceptance"))]
use crate::update::{
    FEED_TIMEOUT,
    download::{
        attachment,
        origin::{Origin, WinHttp},
    },
    verify::production::PUBLIC_KEY,
};
#[cfg(not(feature = "acceptance"))]
use std::time::Instant;

#[cfg(not(feature = "acceptance"))]
pub(super) struct Network<'a> {
    origin: &'a dyn Origin,
    key: &'a [u8; 32],
}

#[cfg(not(feature = "acceptance"))]
pub(super) const SOURCE: Network<'static> = Network {
    origin: &WinHttp,
    key: &PUBLIC_KEY,
};

#[cfg(not(feature = "acceptance"))]
impl Source for Network<'_> {
    fn feed(&self, v: Version, c: &Cancellation) -> anyhow::Result<TrustedFeed> {
        let deadline = Instant::now() + FEED_TIMEOUT;
        let feed = attachment(
            self.origin,
            v,
            "releases.win.json",
            1024 * 1024,
            c,
            Some(deadline),
            |_| {},
        )?;
        let sig = attachment(
            self.origin,
            v,
            "releases.win.json.sig",
            64,
            c,
            Some(deadline),
            |_| {},
        )?;
        Ok(TrustedFeed::verify(self.key, &feed, &sig)?)
    }
    fn package(
        &self,
        v: Version,
        name: &str,
        total: u64,
        c: &Cancellation,
        p: &mut dyn FnMut(Progress),
    ) -> anyhow::Result<Vec<u8>> {
        Ok(attachment(
            self.origin,
            v,
            name,
            total,
            c,
            None,
            |received| p(Progress::Downloading { received, total }),
        )?)
    }
}

#[cfg(feature = "acceptance")]
pub(super) struct Fixture;
#[cfg(feature = "acceptance")]
pub(super) const SOURCE: Fixture = Fixture;
#[cfg(feature = "acceptance")]
impl Source for Fixture {
    fn feed(&self, _: Version, _: &Cancellation) -> anyhow::Result<TrustedFeed> {
        super::acceptance::source()
    }
    fn package(
        &self,
        _: Version,
        name: &str,
        total: u64,
        _: &Cancellation,
        _: &mut dyn FnMut(Progress),
    ) -> anyhow::Result<Vec<u8>> {
        super::acceptance::read_package(name, total)
    }
}

fn check_error(error: anyhow::Error) -> CheckError {
    match error.downcast::<DownloadError>() {
        Ok(DownloadError::Connection(e)) => e,
        _ => CheckError::Malformed,
    }
}

pub(super) trait Source {
    fn feed(&self, v: Version, c: &Cancellation) -> anyhow::Result<TrustedFeed>;
    fn package(
        &self,
        v: Version,
        name: &str,
        total: u64,
        c: &Cancellation,
        p: &mut dyn FnMut(Progress),
    ) -> anyhow::Result<Vec<u8>>;
    fn verified(&self, v: Version, c: &Cancellation) -> anyhow::Result<TrustedFeed> {
        let feed = self.feed(v, c)?;
        anyhow::ensure!(
            feed.latest().is_some_and(|a| a.Version == v.to_string()),
            "更新清單與發行版本不一致"
        );
        Ok(feed)
    }
    fn latest(&self, raw: Response) -> Result<Response, CheckError> {
        let Outcome::Available(release) = evaluate(Ok(raw.clone()), Version::current())? else {
            return Ok(raw);
        };
        let v = release.version;
        let feed = self
            .verified(v, &Cancellation::default())
            .map_err(check_error)?;
        let asset = feed.latest().ok_or(CheckError::Malformed)?;
        let body = serde_json::json!({"tag_name":format!("v{v}"),"body":asset.NotesMarkdown,"draft":false,"prerelease":false});
        Ok(Response {
            status: 200,
            body: body.to_string().into_bytes(),
        })
    }
    fn download(
        &self,
        v: Version,
        c: &Cancellation,
        p: &mut dyn FnMut(Progress),
    ) -> anyhow::Result<(TrustedFeed, TrustedPackage)> {
        anyhow::ensure!(
            v > Version::current() && !c.is_cancelled(),
            "已取消或版本無效"
        );
        p(Progress::CheckingManifest);
        let feed = self.verified(v, c)?;
        let a = feed
            .latest()
            .ok_or_else(|| anyhow::anyhow!("缺少完整更新包"))?;
        let total = a.Size;
        p(Progress::Downloading { received: 0, total });
        let bytes = self.package(v, &a.FileName, total, c, p)?;
        anyhow::ensure!(!c.is_cancelled(), "已取消");
        p(Progress::Verifying);
        let package = feed.verify_bytes(Version::current(), v, bytes)?;
        Ok((feed, package))
    }
}

#[cfg(all(test, not(feature = "acceptance")))]
mod tests;
