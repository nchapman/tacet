use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::{watch, Semaphore};
use tokio::time::timeout;

const MDNS_SERVICE_TYPE: &str = "_tacet._tcp.local.";
const DEFAULT_TACET_PORT: u16 = 4320;
const DISCOVERY_EVENT_NAME: &str = "server-discovery";
const MDNS_BROWSE_WINDOW: Duration = Duration::from_millis(2200);
const LOCALHOST_PROBE_TIMEOUT: Duration = Duration::from_millis(800);
const HTTP_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const TCP_PRECHECK_TIMEOUT: Duration = Duration::from_millis(500);
const TAILSCALE_CMD_TIMEOUT: Duration = Duration::from_millis(2500);
const TAILSCALE_SCAN_BUDGET: Duration = Duration::from_secs(4);
const MAX_MDNS_PROBES: usize = 48;
const MAX_MDNS_ADDRS_PER_SERVICE: usize = 4;
const MDNS_PROBE_CONCURRENCY: usize = 8;
const MAX_TAILSCALE_PEERS: usize = 128;
const TAILSCALE_PROBE_CONCURRENCY: usize = 16;
const MAX_INFO_BODY_BYTES: usize = 32 * 1024;
const MAX_DISPLAY_NAME_CHARS: usize = 64;
const MAX_VERSION_CHARS: usize = 32;
const MAX_SERVER_ID_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum DiscoverySource {
    Local,
    Lan,
    Tailscale,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceStatus {
    Ok,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TailscaleState {
    Scanned,
    Stopped,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredServer {
    pub url: String,
    pub name: String,
    pub host: String,
    pub version: String,
    pub source: DiscoverySource,
    pub tls: bool,
    pub server_id: Option<String>,
    pub local_library: bool,
    pub qobuz: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverySummary {
    pub scan_id: u64,
    pub servers: Vec<DiscoveredServer>,
    pub mdns_status: SourceStatus,
    pub tailscale_status: TailscaleState,
    pub tailscale_peers_checked: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DiscoveryEvent {
    #[serde(rename_all = "camelCase")]
    Started { scan_id: u64 },
    #[serde(rename_all = "camelCase")]
    Found {
        scan_id: u64,
        server: DiscoveredServer,
    },
    #[serde(rename_all = "camelCase")]
    Finished {
        scan_id: u64,
        summary: DiscoverySummary,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeServerInfo {
    name: String,
    version: String,
    api_version: u32,
    #[serde(default)]
    hostname: Option<String>,
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    capabilities: ProbeCapabilities,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeCapabilities {
    #[serde(default)]
    local_library: bool,
    #[serde(default)]
    qobuz: bool,
}

#[derive(Debug, Deserialize)]
struct TailscaleStatusJson {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self", default)]
    self_node: Option<TailscalePeerJson>,
    #[serde(rename = "Peer", default)]
    peers: HashMap<String, TailscalePeerJson>,
}

#[derive(Debug, Clone, Deserialize)]
struct TailscalePeerJson {
    #[serde(rename = "HostName", default)]
    host_name: String,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "OS", default)]
    os: String,
    #[serde(rename = "Tags", default)]
    tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TailscaleTarget {
    display_name: String,
    dns_name: Option<String>,
    ipv4: Ipv4Addr,
    is_self: bool,
}

#[derive(Default)]
pub struct DiscoveryManager {
    scan_seq: AtomicU64,
    cancel_tx: Mutex<Option<watch::Sender<bool>>>,
}

fn build_http_client() -> Result<reqwest::Client, String> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(HTTP_PROBE_TIMEOUT)
        .timeout(HTTP_PROBE_TIMEOUT)
        .build()
        .map_err(|err| format!("Failed to initialize discovery HTTP client: {err}"))
}

impl DiscoveryManager {
    pub fn cancel(&self) {
        if let Ok(mut guard) = self.cancel_tx.lock() {
            if let Some(prev) = guard.take() {
                let _ = prev.send(true);
            }
        }
    }

    pub async fn discover(&self, app: AppHandle) -> Result<DiscoverySummary, String> {
        let scan_id = self.scan_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let (cancel_tx, cancel_rx) = watch::channel(false);
        if let Ok(mut guard) = self.cancel_tx.lock() {
            if let Some(prev) = guard.replace(cancel_tx) {
                let _ = prev.send(true);
            }
        }

        let _ = app.emit_to(
            "main",
            DISCOVERY_EVENT_NAME,
            DiscoveryEvent::Started { scan_id },
        );

        let client = build_http_client()?;

        let collector = Arc::new(DiscoveryCollector::new(app.clone(), scan_id));

        let ((), mdns_status, (tailscale_status, tailscale_peers_checked)) = tokio::join!(
            discover_localhost(client.clone(), Arc::clone(&collector), cancel_rx.clone()),
            discover_mdns(client.clone(), Arc::clone(&collector), cancel_rx.clone()),
            discover_tailscale(client, Arc::clone(&collector), cancel_rx),
        );

        let servers = collector.finish();
        let summary = DiscoverySummary {
            scan_id,
            servers,
            mdns_status,
            tailscale_status,
            tailscale_peers_checked,
        };

        let _ = app.emit_to(
            "main",
            DISCOVERY_EVENT_NAME,
            DiscoveryEvent::Finished {
                scan_id,
                summary: summary.clone(),
            },
        );

        Ok(summary)
    }
}

struct DiscoveryCollector {
    app: AppHandle,
    scan_id: u64,
    inner: Mutex<CollectorState>,
}

#[derive(Default)]
struct CollectorState {
    seen_urls: HashSet<String>,
    seen_local_or_lan_ids: HashSet<String>,
    servers: Vec<DiscoveredServer>,
}

impl DiscoveryCollector {
    fn new(app: AppHandle, scan_id: u64) -> Self {
        Self {
            app,
            scan_id,
            inner: Mutex::new(CollectorState::default()),
        }
    }

    fn record(&self, server: DiscoveredServer) {
        let url_key = server.url.to_ascii_lowercase();
        let mut emit = false;
        if let Ok(mut state) = self.inner.lock() {
            if !state.seen_urls.insert(url_key) {
                return;
            }
            if let Some(sid) = &server.server_id {
                match server.source {
                    DiscoverySource::Local => {
                        state.seen_local_or_lan_ids.insert(sid.clone());
                    }
                    DiscoverySource::Lan => {
                        if !state.seen_local_or_lan_ids.insert(sid.clone()) {
                            // Already recorded on localhost or another LAN interface;
                            // dedupe_and_sort_servers still guarantees Local wins if
                            // Local arrives after Lan.
                            return;
                        }
                    }
                    DiscoverySource::Tailscale => {}
                }
            }
            state.servers.push(server.clone());
            emit = true;
        }
        if emit {
            let _ = self.app.emit_to(
                "main",
                DISCOVERY_EVENT_NAME,
                DiscoveryEvent::Found {
                    scan_id: self.scan_id,
                    server,
                },
            );
        }
    }

    fn finish(&self) -> Vec<DiscoveredServer> {
        let Ok(mut state) = self.inner.lock() else {
            return Vec::new();
        };
        dedupe_and_sort_servers(std::mem::take(&mut state.servers))
    }
}

fn dedupe_and_sort_servers(mut servers: Vec<DiscoveredServer>) -> Vec<DiscoveredServer> {
    let local_ids: HashSet<String> = servers
        .iter()
        .filter(|s| s.source == DiscoverySource::Local)
        .filter_map(|s| s.server_id.clone())
        .collect();

    // Sort deterministically first so multi-homed LAN duplicates always keep the
    // same preferred entry regardless of which NIC answered first.
    servers.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.url.cmp(&b.url))
    });

    // If the exact same running process was found on 127.0.0.1 and via LAN mDNS,
    // keep the Local entry (always reachable even across Wi-Fi changes). Also
    // collapse duplicate LAN cards for multi-homed servers (e.g. Ethernet + Wi-Fi).
    // Keep Tailscale entries separately so users can deliberately pick Tailscale.
    let mut seen_lan_ids = HashSet::new();
    let mut seen_urls = HashSet::new();
    servers.retain(|s| {
        if !seen_urls.insert(s.url.to_ascii_lowercase()) {
            return false;
        }
        if s.source == DiscoverySource::Lan {
            if let Some(sid) = &s.server_id {
                if local_ids.contains(sid) || !seen_lan_ids.insert(sid.clone()) {
                    return false;
                }
            }
        }
        true
    });

    servers
}

async fn discover_localhost(
    client: reqwest::Client,
    collector: Arc<DiscoveryCollector>,
    cancel_rx: watch::Receiver<bool>,
) {
    if *cancel_rx.borrow() {
        return;
    }
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_TACET_PORT));
    if !tcp_port_open(addr, Duration::from_millis(250)).await {
        return;
    }
    let url = format!("http://127.0.0.1:{DEFAULT_TACET_PORT}");
    if let Some(info) = probe_tacet_info(&client, &url, LOCALHOST_PROBE_TIMEOUT).await {
        if *cancel_rx.borrow() {
            return;
        }
        let name = info
            .hostname
            .as_deref()
            .and_then(clean_display_name)
            .unwrap_or_else(|| "This Computer".to_string());
        collector.record(DiscoveredServer {
            url,
            name,
            host: format!("127.0.0.1:{DEFAULT_TACET_PORT}"),
            version: info.version,
            source: DiscoverySource::Local,
            tls: false,
            server_id: info.server_id,
            local_library: info.capabilities.local_library,
            qobuz: info.capabilities.qobuz,
        });
    }
}

async fn discover_mdns(
    client: reqwest::Client,
    collector: Arc<DiscoveryCollector>,
    mut cancel_rx: watch::Receiver<bool>,
) -> SourceStatus {
    let daemon = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(_) => return SourceStatus::Unavailable,
    };
    let receiver = match daemon.browse(MDNS_SERVICE_TYPE) {
        Ok(rx) => rx,
        Err(_) => {
            let _ = daemon.shutdown();
            return SourceStatus::Unavailable;
        }
    };

    let mut probed = HashSet::new();
    let mut probe_tasks = Vec::new();
    let sem = Arc::new(Semaphore::new(MDNS_PROBE_CONCURRENCY));
    let sleep = tokio::time::sleep(MDNS_BROWSE_WINDOW);
    tokio::pin!(sleep);

    loop {
        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    break;
                }
            }
            _ = &mut sleep => break,
            ev = receiver.recv_async() => {
                match ev {
                    Ok(ServiceEvent::ServiceResolved(info)) => {
                        if probe_tasks.len() >= MAX_MDNS_PROBES {
                            continue;
                        }
                        let port = info.get_port();
                        if port == 0 {
                            continue;
                        }
                        let fallback_name = info
                            .get_property_val_str("name")
                            .and_then(clean_display_name)
                            .or_else(|| clean_display_name(info.get_hostname()));
                        let candidates: Vec<Ipv4Addr> = ordered_lan_candidates_v4(info.get_addresses_v4())
                            .into_iter()
                            .filter(|&ip| probed.insert((ip, port)))
                            .take(MAX_MDNS_ADDRS_PER_SERVICE)
                            .collect();
                        if candidates.is_empty() {
                            continue;
                        }
                        let sem = Arc::clone(&sem);
                        let client = client.clone();
                        let collector = Arc::clone(&collector);
                        let cancel = cancel_rx.clone();
                        probe_tasks.push(tokio::spawn(async move {
                            let Ok(_permit) = sem.acquire_owned().await else {
                                return;
                            };
                            for ip in candidates {
                                if *cancel.borrow() {
                                    return;
                                }
                                let url = format!("http://{ip}:{port}");
                                let Some(info) = probe_tacet_info(&client, &url, HTTP_PROBE_TIMEOUT).await else {
                                    continue;
                                };
                                if *cancel.borrow() {
                                    return;
                                }
                                let name = info
                                    .hostname
                                    .as_deref()
                                    .and_then(clean_display_name)
                                    .or(fallback_name)
                                    .unwrap_or_else(|| ip.to_string());
                                collector.record(DiscoveredServer {
                                    url,
                                    name,
                                    host: format!("{ip}:{port}"),
                                    version: info.version,
                                    source: DiscoverySource::Lan,
                                    tls: false,
                                    server_id: info.server_id,
                                    local_library: info.capabilities.local_library,
                                    qobuz: info.capabilities.qobuz,
                                });
                                return;
                            }
                        }));
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
    }

    let _ = daemon.stop_browse(MDNS_SERVICE_TYPE);
    let _ = daemon.shutdown();
    drain_tasks_bounded(probe_tasks, HTTP_PROBE_TIMEOUT, &mut cancel_rx).await;

    SourceStatus::Ok
}

async fn discover_tailscale(
    client: reqwest::Client,
    collector: Arc<DiscoveryCollector>,
    mut cancel_rx: watch::Receiver<bool>,
) -> (TailscaleState, usize) {
    if *cancel_rx.borrow() {
        return (TailscaleState::Unavailable, 0);
    }

    let status_json = match run_tailscale_status(&mut cancel_rx).await {
        Some(json) => json,
        None => return (TailscaleState::Unavailable, 0),
    };

    let (state, targets) = parse_tailscale_targets(&status_json);
    if state != TailscaleState::Scanned || targets.is_empty() {
        return (state, 0);
    }

    let checked = targets.len();
    let sem = Arc::new(Semaphore::new(TAILSCALE_PROBE_CONCURRENCY));
    let mut handles = Vec::with_capacity(checked);

    for target in targets {
        let sem = Arc::clone(&sem);
        let client = client.clone();
        let collector = Arc::clone(&collector);
        let cancel = cancel_rx.clone();

        handles.push(tokio::spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            if *cancel.borrow() {
                return;
            }
            probe_tailscale_target(target, &client, &collector, &cancel).await;
        }));
    }

    drain_tasks_bounded(handles, TAILSCALE_SCAN_BUDGET, &mut cancel_rx).await;

    (TailscaleState::Scanned, checked)
}

/// Awaits a batch of probe tasks under a single shared deadline and aborts any
/// stragglers if the deadline elapses or the scan is cancelled.
async fn drain_tasks_bounded(
    handles: Vec<tokio::task::JoinHandle<()>>,
    max_wait: Duration,
    cancel_rx: &mut watch::Receiver<bool>,
) {
    if handles.is_empty() {
        return;
    }
    let abort_handles: Vec<_> = handles
        .iter()
        .map(tokio::task::JoinHandle::abort_handle)
        .collect();
    let wait_all = async move {
        for handle in handles {
            let _ = handle.await;
        }
    };
    tokio::select! {
        biased;
        _ = async {
            while !*cancel_rx.borrow() {
                if cancel_rx.changed().await.is_err() {
                    break;
                }
            }
        } => {
            for ah in abort_handles {
                ah.abort();
            }
        }
        _ = tokio::time::sleep(max_wait) => {
            for ah in abort_handles {
                ah.abort();
            }
        }
        () = wait_all => {}
    }
}

async fn probe_tailscale_target(
    target: TailscaleTarget,
    client: &reqwest::Client,
    collector: &DiscoveryCollector,
    cancel: &watch::Receiver<bool>,
) {
    let https_addr = SocketAddr::from((target.ipv4, 443));
    let http_addr = SocketAddr::from((target.ipv4, DEFAULT_TACET_PORT));

    // Fast parallel TCP pre-check avoids waiting for full HTTP timeouts on silent peers.
    let (https_open, http_open) = tokio::join!(
        async {
            if target.dns_name.is_some() {
                tcp_port_open(https_addr, TCP_PRECHECK_TIMEOUT).await
            } else {
                false
            }
        },
        async {
            if target.is_self {
                // Skip plain HTTP on Self (localhost already covers it); still probe HTTPS Tailscale Serve.
                false
            } else {
                tcp_port_open(http_addr, TCP_PRECHECK_TIMEOUT).await
            }
        }
    );

    if *cancel.borrow() {
        return;
    }

    // Prefer HTTPS (e.g. `tailscale serve`) when available on MagicDNS.
    if https_open {
        if let Some(dns) = &target.dns_name {
            let url = format!("https://{dns}");
            if let Some(info) = probe_tacet_info(client, &url, HTTP_PROBE_TIMEOUT).await {
                if !*cancel.borrow() {
                    let name = info
                        .hostname
                        .as_deref()
                        .and_then(clean_display_name)
                        .unwrap_or_else(|| target.display_name.clone());
                    collector.record(DiscoveredServer {
                        url,
                        name,
                        host: dns.clone(),
                        version: info.version,
                        source: DiscoverySource::Tailscale,
                        tls: true,
                        server_id: info.server_id,
                        local_library: info.capabilities.local_library,
                        qobuz: info.capabilities.qobuz,
                    });
                    return;
                }
            }
        }
    }

    if http_open && !*cancel.borrow() {
        // Try MagicDNS first for clean readable URLs; fall back to Tailscale IPv4 if MagicDNS doesn't resolve.
        let candidates: Vec<(String, String)> = match &target.dns_name {
            Some(dns) => vec![
                (
                    format!("http://{dns}:{DEFAULT_TACET_PORT}"),
                    format!("{dns}:{DEFAULT_TACET_PORT}"),
                ),
                (
                    format!("http://{}:{DEFAULT_TACET_PORT}", target.ipv4),
                    format!("{}:{DEFAULT_TACET_PORT}", target.ipv4),
                ),
            ],
            None => vec![(
                format!("http://{}:{DEFAULT_TACET_PORT}", target.ipv4),
                format!("{}:{DEFAULT_TACET_PORT}", target.ipv4),
            )],
        };

        for (url, host) in candidates {
            if *cancel.borrow() {
                return;
            }
            if let Some(info) = probe_tacet_info(client, &url, HTTP_PROBE_TIMEOUT).await {
                if !*cancel.borrow() {
                    let name = info
                        .hostname
                        .as_deref()
                        .and_then(clean_display_name)
                        .unwrap_or_else(|| target.display_name.clone());
                    collector.record(DiscoveredServer {
                        url,
                        name,
                        host,
                        version: info.version,
                        source: DiscoverySource::Tailscale,
                        tls: false,
                        server_id: info.server_id,
                        local_library: info.capabilities.local_library,
                        qobuz: info.capabilities.qobuz,
                    });
                }
                return;
            }
        }
    }
}

async fn tcp_port_open(addr: SocketAddr, max_wait: Duration) -> bool {
    matches!(timeout(max_wait, TcpStream::connect(addr)).await, Ok(Ok(_)))
}

async fn probe_tacet_info(
    client: &reqwest::Client,
    base_url: &str,
    max_wait: Duration,
) -> Option<ProbeServerInfo> {
    let deadline = tokio::time::Instant::now() + max_wait;
    let info_url = format!("{}/api/v1/info", base_url.trim_end_matches('/'));
    let mut resp = timeout(max_wait, client.get(&info_url).send())
        .await
        .ok()?
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_INFO_BODY_BYTES as u64 {
            return None;
        }
    }

    let mut body = Vec::new();
    while let Some(chunk) = {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        timeout(remaining, resp.chunk()).await.ok()?.ok()?
    } {
        if body.len().saturating_add(chunk.len()) > MAX_INFO_BODY_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }

    parse_probe_server_info(&body)
}

fn parse_probe_server_info(body: &[u8]) -> Option<ProbeServerInfo> {
    if body.len() > MAX_INFO_BODY_BYTES {
        return None;
    }
    let mut info: ProbeServerInfo = serde_json::from_slice(body).ok()?;
    if info.name != "tacet" || info.api_version != 1 {
        return None;
    }
    info.version = clean_bounded_text(&info.version, MAX_VERSION_CHARS).unwrap_or_default();
    info.hostname = info.hostname.as_deref().and_then(clean_display_name);
    info.server_id = info
        .server_id
        .as_deref()
        .and_then(|s| clean_bounded_text(s, MAX_SERVER_ID_CHARS));
    Some(info)
}

fn tailscale_binary_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
            PathBuf::from("/opt/homebrew/bin/tailscale"),
            PathBuf::from("/usr/local/bin/tailscale"),
            PathBuf::from("tailscale"),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let mut candidates = vec![
            PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"),
            PathBuf::from(r"C:\Program Files (x86)\Tailscale\tailscale.exe"),
        ];
        // Also search explicit PATH entries without falling back to the current working directory.
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                if dir.is_absolute() {
                    let candidate = dir.join("tailscale.exe");
                    if !candidates.contains(&candidate) {
                        candidates.push(candidate);
                    }
                }
            }
        }
        candidates
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        vec![
            PathBuf::from("/usr/bin/tailscale"),
            PathBuf::from("/usr/local/bin/tailscale"),
            PathBuf::from("tailscale"),
        ]
    }
}

async fn run_tailscale_status(cancel_rx: &mut watch::Receiver<bool>) -> Option<String> {
    for bin in tailscale_binary_candidates() {
        if *cancel_rx.borrow() {
            return None;
        }
        let mut cmd = Command::new(&bin);
        cmd.args(["status", "--json"]).kill_on_drop(true);
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let result = tokio::select! {
            biased;
            _ = async {
                while !*cancel_rx.borrow() {
                    if cancel_rx.changed().await.is_err() {
                        break;
                    }
                }
            } => return None,
            res = timeout(TAILSCALE_CMD_TIMEOUT, cmd.output()) => res,
        };

        let output = match result {
            Ok(Ok(output)) => output,
            Ok(Err(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            // Binary existed and either timed out or failed to execute; don't amplify
            // timeouts by retrying duplicate wrapper paths serially.
            Ok(Err(_)) | Err(_) => return None,
        };

        // Even when `tailscale status --json` exits non-zero (e.g. daemon stopped),
        // it often still emits valid JSON containing `BackendState`.
        if let Ok(text) = String::from_utf8(output.stdout) {
            if !text.trim().is_empty() && serde_json::from_str::<TailscaleStatusJson>(&text).is_ok()
            {
                return Some(text);
            }
        }
        return None;
    }
    None
}

fn is_tailscale_cgnat_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0b1100_0000) == 64
}

fn is_mobile_os(os: &str) -> bool {
    let lower = os.trim().to_ascii_lowercase();
    lower == "ios" || lower == "android"
}

fn is_mullvad_exit_node(peer: &TailscalePeerJson) -> bool {
    let dns = peer
        .dns_name
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if dns.ends_with(".mullvad.ts.net") {
        return true;
    }
    peer.tags
        .iter()
        .any(|tag| tag.eq_ignore_ascii_case("tag:mullvad-exit-node"))
}

fn parse_tailscale_targets(raw_json: &str) -> (TailscaleState, Vec<TailscaleTarget>) {
    let Ok(parsed) = serde_json::from_str::<TailscaleStatusJson>(raw_json) else {
        return (TailscaleState::Unavailable, Vec::new());
    };
    if !parsed.backend_state.eq_ignore_ascii_case("Running") {
        return (TailscaleState::Stopped, Vec::new());
    }

    let mut targets = Vec::new();
    let mut seen_ips = HashSet::new();

    let mut push_peer = |peer: TailscalePeerJson, is_self: bool| {
        if targets.len() >= MAX_TAILSCALE_PEERS {
            return;
        }
        if !peer.online || (!is_self && (is_mobile_os(&peer.os) || is_mullvad_exit_node(&peer))) {
            return;
        }
        let Some(ipv4) = peer
            .tailscale_ips
            .iter()
            .filter_map(|s| s.parse::<IpAddr>().ok())
            .find_map(|ip| match ip {
                IpAddr::V4(v4) if is_tailscale_cgnat_v4(v4) => Some(v4),
                _ => None,
            })
        else {
            return;
        };
        if !seen_ips.insert(ipv4) {
            return;
        }
        let dns_name = clean_dns_name(&peer.dns_name);
        let display_name = clean_display_name(&peer.host_name)
            .or_else(|| {
                dns_name
                    .as_deref()
                    .and_then(|d| d.split('.').next())
                    .and_then(clean_display_name)
            })
            .unwrap_or_else(|| ipv4.to_string());

        targets.push(TailscaleTarget {
            display_name,
            dns_name,
            ipv4,
            is_self,
        });
    };

    if let Some(self_node) = parsed.self_node {
        push_peer(self_node, true);
    }

    let mut peer_list: Vec<TailscalePeerJson> = parsed.peers.into_values().collect();
    peer_list.sort_by(|a, b| {
        a.host_name
            .to_ascii_lowercase()
            .cmp(&b.host_name.to_ascii_lowercase())
            .then_with(|| {
                a.dns_name
                    .to_ascii_lowercase()
                    .cmp(&b.dns_name.to_ascii_lowercase())
            })
    });
    for peer in peer_list {
        push_peer(peer, false);
    }

    (TailscaleState::Scanned, targets)
}

fn is_cloud_metadata_v4(ip: Ipv4Addr) -> bool {
    ip == Ipv4Addr::new(169, 254, 169, 254)
}

/// Strictly allowlists private RFC 1918 LAN IPv4 addresses (plus non-metadata
/// link-local as a last resort) and orders them deterministically so multi-homed
/// hosts (e.g. Docker `172.17.x.x` + home LAN `192.168.x.x`) probe the LAN NIC
/// first and can fall back cleanly.
fn ordered_lan_candidates_v4(addrs: HashSet<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut allowed: Vec<Ipv4Addr> = addrs
        .into_iter()
        .filter(|ip| ip.is_private() || (ip.is_link_local() && !is_cloud_metadata_v4(*ip)))
        .collect();
    allowed.sort_by_key(|ip| {
        let [a, b, ..] = ip.octets();
        let rank = if a == 192 && b == 168 {
            0
        } else if a == 10 {
            1
        } else if ip.is_private() {
            // 172.16.0.0/12 (frequently used by Docker/container bridges)
            2
        } else {
            // 169.254.0.0/16 link-local
            3
        };
        (rank, ip.octets())
    });
    allowed
}

fn clean_dns_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 253 || trimmed.contains("..") {
        return None;
    }
    let valid = trimmed.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    if valid {
        Some(trimmed)
    } else {
        None
    }
}

fn is_disallowed_control_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
        )
}

fn clean_bounded_text(raw: &str, max_chars: usize) -> Option<String> {
    let sanitized: String = raw
        .chars()
        .filter(|ch| !is_disallowed_control_char(*ch))
        .collect();
    let trimmed: String = sanitized.trim().chars().take(max_chars).collect();
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn clean_display_name(raw: &str) -> Option<String> {
    let sanitized: String = raw
        .chars()
        .filter(|ch| !is_disallowed_control_char(*ch))
        .collect();
    let trimmed = sanitized.trim().trim_end_matches('.');
    let without_local = trimmed
        .strip_suffix(".local")
        .or_else(|| trimmed.strip_suffix(".LOCAL"))
        .unwrap_or(trimmed)
        .trim();
    clean_bounded_text(without_local, MAX_DISPLAY_NAME_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_running_tailscale_status_and_skips_offline_and_mobile_peers() {
        let raw = r#"{
            "BackendState": "Running",
            "Self": {
                "HostName": "macbook",
                "DNSName": "macbook.tail123.ts.net.",
                "TailscaleIPs": ["100.64.0.1", "fd7a:115c::1"],
                "Online": true,
                "OS": "macos"
            },
            "Peer": {
                "p1": {
                    "HostName": "music-nas",
                    "DNSName": "music-nas.tail123.ts.net.",
                    "TailscaleIPs": ["100.88.10.5"],
                    "Online": true,
                    "OS": "linux"
                },
                "p2": {
                    "HostName": "iphone",
                    "DNSName": "iphone.tail123.ts.net.",
                    "TailscaleIPs": ["100.88.10.6"],
                    "Online": true,
                    "OS": "iOS"
                },
                "p3": {
                    "HostName": "sleeping-pc",
                    "DNSName": "sleeping-pc.tail123.ts.net.",
                    "TailscaleIPs": ["100.88.10.7"],
                    "Online": false,
                    "OS": "windows"
                }
            }
        }"#;

        let (state, targets) = parse_tailscale_targets(raw);
        assert_eq!(state, TailscaleState::Scanned);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].display_name, "macbook");
        assert!(targets[0].is_self);
        assert_eq!(targets[1].display_name, "music-nas");
        assert_eq!(
            targets[1].dns_name.as_deref(),
            Some("music-nas.tail123.ts.net")
        );
        assert_eq!(targets[1].ipv4, Ipv4Addr::new(100, 88, 10, 5));
        assert!(!targets[1].is_self);
    }

    #[test]
    fn reports_stopped_when_tailscale_backend_is_not_running() {
        let raw = r#"{"BackendState": "Stopped", "Peer": {}}"#;
        let (state, targets) = parse_tailscale_targets(raw);
        assert_eq!(state, TailscaleState::Stopped);
        assert!(targets.is_empty());
    }

    #[test]
    fn skips_mullvad_exit_nodes_and_sorts_case_insensitively() {
        let raw = r#"{
            "BackendState": "Running",
            "Peer": {
                "m1": {
                    "HostName": "al-tia-wg-001",
                    "DNSName": "al-tia-wg-001.mullvad.ts.net.",
                    "TailscaleIPs": ["100.64.1.1"],
                    "Online": true,
                    "OS": "linux"
                },
                "m2": {
                    "HostName": "de-fra-exit",
                    "DNSName": "de-fra-exit.tail123.ts.net.",
                    "TailscaleIPs": ["100.64.1.2"],
                    "Online": true,
                    "OS": "linux",
                    "Tags": ["tag:mullvad-exit-node"]
                },
                "p1": {
                    "HostName": "zeta-nas",
                    "DNSName": "zeta-nas.tail123.ts.net.",
                    "TailscaleIPs": ["100.88.10.9"],
                    "Online": true,
                    "OS": "linux"
                },
                "p2": {
                    "HostName": "Alpha-Server",
                    "DNSName": "alpha-server.tail123.ts.net.",
                    "TailscaleIPs": ["100.88.10.8"],
                    "Online": true,
                    "OS": "linux"
                }
            }
        }"#;

        let (state, targets) = parse_tailscale_targets(raw);
        assert_eq!(state, TailscaleState::Scanned);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].display_name, "Alpha-Server");
        assert_eq!(targets[1].display_name, "zeta-nas");
    }

    #[test]
    fn dedupes_same_process_lan_against_local_and_multi_homed_lan_but_keeps_tailscale() {
        let mk =
            |url: &str, name: &str, source: DiscoverySource, sid: Option<&str>| DiscoveredServer {
                url: url.into(),
                name: name.into(),
                host: url.into(),
                version: "0.11.0".into(),
                source,
                tls: url.starts_with("https://"),
                server_id: sid.map(str::to_string),
                local_library: true,
                qobuz: false,
            };

        let result = dedupe_and_sort_servers(vec![
            mk(
                "http://nas.ts.net:4320",
                "nas",
                DiscoverySource::Tailscale,
                Some("s-nas"),
            ),
            mk(
                "http://192.168.1.5:4320",
                "macbook",
                DiscoverySource::Lan,
                Some("s-local"),
            ),
            mk(
                "http://127.0.0.1:4320",
                "macbook",
                DiscoverySource::Local,
                Some("s-local"),
            ),
            mk(
                "http://192.168.1.20:4320",
                "nas",
                DiscoverySource::Lan,
                Some("s-nas"),
            ),
            mk(
                "http://192.168.1.10:4320",
                "nas",
                DiscoverySource::Lan,
                Some("s-nas"),
            ),
        ]);

        assert_eq!(result.len(), 3);
        assert_eq!(result[0].source, DiscoverySource::Local);
        assert_eq!(result[1].source, DiscoverySource::Lan);
        assert_eq!(result[1].url, "http://192.168.1.10:4320");
        assert_eq!(result[2].source, DiscoverySource::Tailscale);
        assert_eq!(result[2].name, "nas");
    }

    #[test]
    fn ordered_lan_candidates_rejects_public_metadata_cgnat_and_deprioritizes_docker_bridge() {
        let addrs: HashSet<Ipv4Addr> = [
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(169, 254, 169, 254),
            Ipv4Addr::new(100, 88, 10, 5),
            Ipv4Addr::new(224, 0, 0, 251),
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(169, 254, 10, 2),
            Ipv4Addr::new(172, 17, 0, 1),
            Ipv4Addr::new(10, 0, 0, 15),
            Ipv4Addr::new(192, 168, 1, 42),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            ordered_lan_candidates_v4(addrs),
            vec![
                Ipv4Addr::new(192, 168, 1, 42),
                Ipv4Addr::new(10, 0, 0, 15),
                Ipv4Addr::new(172, 17, 0, 1),
                Ipv4Addr::new(169, 254, 10, 2),
            ]
        );
    }

    #[test]
    fn parse_probe_server_info_rejects_oversized_body_and_sanitizes_metadata() {
        let oversized = vec![b' '; MAX_INFO_BODY_BYTES + 1];
        assert!(parse_probe_server_info(&oversized).is_none());

        let long_version = "9".repeat(120);
        let payload = format!(
            r#"{{"name":"tacet","version":"{long_version}\u0007\u202E","apiVersion":1,"hostname":"nas\u0000\u202E.local","serverId":"abc\n123"}}"#
        );
        let info = parse_probe_server_info(payload.as_bytes()).expect("valid info");
        assert_eq!(info.version.len(), MAX_VERSION_CHARS);
        assert_eq!(info.hostname.as_deref(), Some("nas"));
        assert_eq!(info.server_id.as_deref(), Some("abc123"));
    }

    #[test]
    fn clean_dns_name_rejects_unsafe_characters() {
        assert_eq!(
            clean_dns_name("Kamek.Tail94dbe.ts.net."),
            Some("kamek.tail94dbe.ts.net".into())
        );
        assert_eq!(clean_dns_name("bad/host.ts.net"), None);
        assert_eq!(clean_dns_name("user@host.ts.net"), None);
        assert_eq!(clean_dns_name("a..b.ts.net"), None);
        assert_eq!(clean_dns_name("-bad.ts.net"), None);
    }

    #[test]
    fn builds_discovery_http_client_with_ring_tls_provider() {
        assert!(build_http_client().is_ok());
    }
}
