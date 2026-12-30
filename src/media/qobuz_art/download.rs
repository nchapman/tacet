use std::time::Duration;

use axum::http::{StatusCode, header};
use url::Url;

use crate::media::is_allowed_remote_art_host;
use crate::media::radio_input::{NoDnsFallback, checked_answers};

pub(super) const MAX_BYTES: usize = 10 << 20;

// Single canonical public, unsigned descriptor. Re-apply this policy on every
// hop, including relative redirects, and to values loaded from the index.
pub(super) fn trusted(url: &Url) -> bool {
    url.as_str().len() <= 2048
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(is_allowed_remote_art_host)
        && url.path() != "/"
}

#[derive(Default, Clone)]
pub(super) struct Validators {
    pub etag: Option<String>,
    pub modified: Option<String>,
}

pub(super) enum Download {
    Image(Vec<u8>, Validators),
    Unchanged,
    Missing,
    Denied,
}

#[async_trait::async_trait]
pub(super) trait Downloader: Send + Sync {
    async fn fetch(&self, url: Url, validators: Validators) -> Option<Download>;
}

pub(super) struct Cdn;

#[async_trait::async_trait]
impl Downloader for Cdn {
    async fn fetch(&self, mut url: Url, validators: Validators) -> Option<Download> {
        for _ in 0..4 {
            if !trusted(&url) {
                return None;
            }
            let host = url.host_str()?;
            let answers = checked_answers(
                tokio::net::lookup_host((format!("{host}.").as_str(), 443))
                    .await
                    .ok()?,
            )
            .ok()?;
            let client = reqwest::Client::builder()
                .no_proxy()
                .no_gzip()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_secs(5))
                .dns_resolver(NoDnsFallback)
                .resolve_to_addrs(host, &answers)
                .build()
                .ok()?;
            let mut request = client.get(url.clone());
            if let Some(etag) = &validators.etag {
                request = request.header(header::IF_NONE_MATCH, etag);
            }
            if let Some(date) = &validators.modified {
                request = request.header(header::IF_MODIFIED_SINCE, date);
            }
            let response = request.send().await.ok()?;
            if !answers.contains(&response.remote_addr()?) {
                return None;
            }
            match response.status() {
                StatusCode::NOT_MODIFIED => return Some(Download::Unchanged),
                StatusCode::NOT_FOUND | StatusCode::GONE => return Some(Download::Missing),
                StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => return Some(Download::Denied),
                StatusCode::OK => return read_image(response).await,
                status if status.is_redirection() => {
                    url = url
                        .join(response.headers().get(header::LOCATION)?.to_str().ok()?)
                        .ok()?;
                }
                _ => return None,
            }
        }
        None
    }
}

async fn read_image(mut response: reqwest::Response) -> Option<Download> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return None;
    }
    let field = |name| {
        response
            .headers()
            .get(name)?
            .to_str()
            .ok()
            .filter(|s| s.len() <= 1024)
            .map(str::to_owned)
    };
    let validators = Validators {
        etag: field(header::ETAG),
        modified: field(header::LAST_MODIFIED),
    };
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > MAX_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(Download::Image(bytes, validators))
}
