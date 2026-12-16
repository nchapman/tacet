use std::time::Duration;

use rand::seq::SliceRandom;
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio::time::Instant;

use super::{Result, records::Page};

const ALL: &str = "https://all.api.radio-browser.info";
const FALLBACK: &str = "https://de1.api.radio-browser.info";
const MAX_BYTES: usize = 6 * 1024 * 1024;

pub(super) struct Mirrors {
    client: Client,
    hosts: Mutex<Option<(Instant, Vec<String>)>>,
    #[cfg(test)]
    fixed: bool,
}

impl Mirrors {
    pub(super) fn new() -> Self {
        Self {
            client: client(true),
            hosts: Mutex::default(),
            #[cfg(test)]
            fixed: false,
        }
    }

    #[cfg(test)]
    pub(super) fn fixed(hosts: Vec<String>) -> Self {
        Self {
            client: client(false),
            hosts: Mutex::new(Some((Instant::now(), hosts))),
            fixed: true,
        }
    }

    async fn hosts(&self) -> Vec<String> {
        let mut hosts = self.hosts.lock().await;
        #[cfg(test)]
        if self.fixed {
            return hosts.as_ref().unwrap().1.clone();
        }
        if let Some((expires, list)) = &*hosts
            && *expires > Instant::now()
        {
            return list.clone();
        }
        // Radio Browser's HTTPS bootstrap (examples/serverlist-browser.js). Treat even
        // this list as untrusted: take only a single DNS label, never an IP or URL.
        let request = self
            .client
            .get(format!("{ALL}/json/servers"))
            .timeout(Duration::from_secs(2));
        let list = match body(request, 32 * 1024).await {
            Ok(bytes) => mirror_list(&bytes),
            Err(_) => Vec::new(),
        };
        let ttl = if list.is_empty() { 60 } else { 3600 };
        let list = rotation(list);
        *hosts = Some((Instant::now() + Duration::from_secs(ttl), list.clone()));
        list
    }

    pub(super) async fn fetch(
        &self,
        path: &str,
        params: &[(&str, &str)],
        limit: usize,
    ) -> Result<Page> {
        let mut failure = StatusCode::BAD_GATEWAY;
        let max_bytes = (limit * 4096).clamp(64 * 1024, MAX_BYTES);
        for host in self.hosts().await {
            let request = self
                .client
                .get(format!("{host}{path}"))
                .query(params)
                .query(&[("hidebroken", "true"), ("limit", &limit.to_string())]);
            let bytes = match body(request, max_bytes).await {
                Ok(bytes) => bytes,
                Err(status) => {
                    failure = status;
                    continue;
                }
            };
            // A dense geo page can be several MiB; keep parsing off the async workers.
            if let Ok(Ok(page)) =
                tokio::task::spawn_blocking(move || Page::parse(&bytes, limit)).await
            {
                // Don’t keep making users wait for a failed primary on subsequent queries.
                if let Some((_, list)) = self.hosts.lock().await.as_mut()
                    && let Some(index) = list.iter().position(|h| *h == host)
                {
                    list.swap(0, index);
                }
                return Ok(page);
            }
            failure = StatusCode::BAD_GATEWAY;
        }
        Err(failure)
    }
}

fn rotation(mut list: Vec<String>) -> Vec<String> {
    // Keep requests bounded to three attempts, including both known mirrors.
    list.retain(|host| host != FALLBACK && host != ALL);
    list.shuffle(&mut rand::rng());
    list.truncate(1);
    list.extend([FALLBACK.to_owned(), ALL.to_owned()]);
    list
}

fn client(https: bool) -> Client {
    Client::builder()
        .https_only(https)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Tacet/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(3))
        .build()
        .expect("Radio Browser HTTP client")
}

#[derive(Deserialize)]
struct Server {
    name: String,
}

fn mirror_list(bytes: &[u8]) -> Vec<String> {
    let mut hosts = Vec::new();
    for server in serde_json::from_slice::<Vec<Server>>(bytes).unwrap_or_default() {
        let Some(label) = server.name.strip_suffix(".api.radio-browser.info") else {
            continue;
        };
        if !(1..=63).contains(&label.len()) || !label.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let host = format!("https://{}", server.name.to_ascii_lowercase());
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

async fn body(request: RequestBuilder, max: usize) -> Result<Vec<u8>> {
    let mut response = request.send().await.map_err(network_error)?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|len| len > max as u64)
    {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if chunk.len() > max - bytes.len() {
            return Err(StatusCode::BAD_GATEWAY);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn network_error(error: reqwest::Error) -> StatusCode {
    if error.is_timeout() {
        StatusCode::GATEWAY_TIMEOUT
    } else {
        StatusCode::BAD_GATEWAY
    }
}

#[test]
fn rotation_reserves_both_fallbacks_even_for_large_server_lists() {
    let hosts = (1..=4)
        .map(|i| format!("https://at{i}.api.radio-browser.info"))
        .collect();
    let list = rotation(hosts);
    assert_eq!(list.len(), 3);
    assert_eq!(&list[1..], [FALLBACK, ALL]);
    assert_eq!(rotation(vec![ALL.into(), FALLBACK.into()]), [FALLBACK, ALL]);
}

#[test]
fn only_radio_browser_hostnames_survive_discovery() {
    let list = mirror_list(br#"[
        {"name":"de1.api.radio-browser.info"}, {"name":"de1.api.radio-browser.info"},
        {"name":"bad.api.radio-browser.info.evil.com"}, {"name":"attacker.com/.api.radio-browser.info"},
        {"name":"foo.bar.api.radio-browser.info"}, {"name":"127.0.0.1"},
        {"name":"x@evil.com#.api.radio-browser.info"}, {"name":"at1.api.radio-browser.info"}
    ]"#);
    assert_eq!(list, [FALLBACK, "https://at1.api.radio-browser.info"]);
}
