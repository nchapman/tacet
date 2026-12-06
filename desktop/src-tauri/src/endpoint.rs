use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex as StdMutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tacet_audio::OutputDevice;
use tacet_endpoint::{EndpointConfig, RunningEndpoint};
use tauri::Url;
use tokio::sync::{watch, Mutex as AsyncMutex};
use tokio::task::AbortHandle;
use tokio::time::timeout;

const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AudioDevice {
    pub id: String,
    pub description: String,
    pub supports_exclusive: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointStartRequest {
    pub server_url: String,
    pub device: String,
    pub exclusive: bool,
    pub name: String,
    pub uuid: String,
    /// Opt-in multicast Songcast sender: lets this computer act as a group
    /// leader. Off by default because binding the sender's multicast socket can
    /// fail on Tailscale/point-to-point links.
    pub songcast_sender: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointStartResult {
    pub description_url: String,
    pub local_ip: String,
    pub controller_ip: String,
    /// Songcast sender URI when the sender is enabled; `None` otherwise.
    pub songcast_url: Option<String>,
}

struct ActiveEndpoint {
    shutdown_tx: watch::Sender<bool>,
    done_rx: mpsc::Receiver<()>,
    handle: tokio::task::JoinHandle<()>,
}

struct ExitHandle {
    shutdown_tx: watch::Sender<bool>,
    done_rx: mpsc::Receiver<()>,
    abort_handle: AbortHandle,
}

#[derive(Default)]
pub struct EndpointManager {
    /// Serializes async start/stop transitions so rapid device changes never overlap.
    lifecycle: AsyncMutex<Option<ActiveEndpoint>>,
    /// Mirrors the active shutdown channel for synchronous teardown on app exit.
    exit_handle: StdMutex<Option<ExitHandle>>,
    /// Monotonic generation counter invalidating in-flight starts superseded by a newer start/stop.
    generation: AtomicU64,
}

impl EndpointManager {
    pub async fn list_devices(&self) -> Result<Vec<AudioDevice>, String> {
        let mut handle = tauri::async_runtime::spawn_blocking(tacet_audio::list_devices);
        let raw = match timeout(START_TIMEOUT, &mut handle).await {
            Ok(joined) => joined.map_err(|err| format!("Audio device lookup failed: {err}"))?,
            Err(_) => {
                handle.abort();
                return Err("Timed out listing local audio devices.".to_string());
            }
        };
        Ok(map_output_devices(raw, std::env::consts::OS))
    }

    pub async fn start(&self, req: EndpointStartRequest) -> Result<EndpointStartResult, String> {
        let name = req.name.trim().to_string();
        if name.is_empty() {
            return Err("Endpoint name cannot be empty.".into());
        }
        let uuid = req.uuid.trim().to_string();
        if uuid.is_empty() {
            return Err("Endpoint UUID cannot be empty.".into());
        }

        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;

        // Resolve network route before taking the lifecycle lock so slow DNS
        // never blocks stop() or concurrent requests; re-check generation under
        // the lock so superseded starts never replace a newer or stopped state.
        let server_url = req.server_url.clone();
        let (local_ip, controller_ip) =
            tauri::async_runtime::spawn_blocking(move || resolve_network_for_server(&server_url))
                .await
                .map_err(|err| format!("Network route lookup failed: {err}"))??;

        let mut guard = self.lifecycle.lock().await;
        if self.generation.load(Ordering::SeqCst) != gen {
            return Err("Endpoint start was superseded by a newer request.".into());
        }
        if let Some(prev) = guard.take() {
            self.clear_exit_handle();
            stop_endpoint(prev).await;
        }

        let audio_device = {
            let trimmed = req.device.trim();
            if trimmed.is_empty() {
                "auto".to_string()
            } else {
                trimmed.to_string()
            }
        };

        let cfg = EndpointConfig {
            listen: format!("{local_ip}:0"),
            controller: Some(controller_ip.to_string()),
            room: None,
            name,
            uuid,
            no_ssdp: true,
            // The Songcast sender is opt-in: when enabled, this computer
            // advertises a leader presentation URI so it can host a multi-room
            // group. Unicast is fine — the backend's SongcastController accepts
            // either ohu:// (unicast) or ohm:// (multicast) leader URIs.
            no_sender: !req.songcast_sender,
            // Advertise and bind the sender on the resolved bind IP (the
            // interface routing to the server); no channel means unicast.
            advertise_host: None,
            songcast_interface: None,
            songcast_channel: None,
            allow_local_files: false,
            audio_device,
            exclusive: req.exclusive,
            initial_volume: None,
            quiet: false,
        };

        let endpoint = timeout(START_TIMEOUT, RunningEndpoint::start(cfg))
            .await
            .map_err(|_| "Timed out waiting for local audio endpoint to start.".to_string())??;

        let description_url = endpoint.openhome_url().to_string();
        // Read before `endpoint` is moved into the shutdown task below.
        let songcast_url = endpoint.sender_uri().map(|u| u.to_string());

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let (done_tx_async, done_rx_async) = mpsc::channel::<()>();
        let (done_tx_exit, done_rx_exit) = mpsc::channel::<()>();

        let handle = tokio::spawn(async move {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
            endpoint.shutdown().await;
            let _ = done_tx_async.send(());
            let _ = done_tx_exit.send(());
        });

        if let Ok(mut exit_guard) = self.exit_handle.lock() {
            *exit_guard = Some(ExitHandle {
                shutdown_tx: shutdown_tx.clone(),
                done_rx: done_rx_exit,
                abort_handle: handle.abort_handle(),
            });
        }

        *guard = Some(ActiveEndpoint {
            shutdown_tx,
            done_rx: done_rx_async,
            handle,
        });

        Ok(EndpointStartResult {
            description_url,
            local_ip: local_ip.to_string(),
            controller_ip: controller_ip.to_string(),
            songcast_url,
        })
    }

    pub async fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.lifecycle.lock().await;
        if let Some(prev) = guard.take() {
            self.clear_exit_handle();
            stop_endpoint(prev).await;
        }
    }

    /// Synchronous teardown for `RunEvent::Exit` / `Drop` so exclusive audio
    /// devices (e.g. CoreAudio hog mode) are released before process exit.
    pub fn stop_blocking(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let exit = self
            .exit_handle
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(exit) = exit {
            let _ = exit.shutdown_tx.send(true);
            if exit.done_rx.recv_timeout(STOP_TIMEOUT).is_err() {
                exit.abort_handle.abort();
            }
        }
    }

    fn clear_exit_handle(&self) {
        if let Ok(mut exit_guard) = self.exit_handle.lock() {
            *exit_guard = None;
        }
    }
}

impl Drop for EndpointManager {
    fn drop(&mut self) {
        self.stop_blocking();
    }
}

async fn stop_endpoint(mut active: ActiveEndpoint) {
    let _ = active.shutdown_tx.send(true);
    if timeout(STOP_TIMEOUT, &mut active.handle).await.is_err() {
        active.handle.abort();
        let _ = active.handle.await;
    }
    drop(active.done_rx);
}

pub fn supports_exclusive_device(os: &str, id: &str) -> bool {
    let Some((driver, rest)) = id.split_once('/') else {
        return false;
    };
    if rest.is_empty() || rest == "default" {
        return false;
    }
    match os {
        "macos" => driver == "coreaudio" || driver == "coreaudio_exclusive",
        "windows" => driver == "wasapi",
        "linux" => driver == "alsa" && rest.starts_with("hw:") && rest.len() > 3,
        _ => false,
    }
}

pub fn map_output_devices(raw: Vec<OutputDevice>, os: &str) -> Vec<AudioDevice> {
    raw.into_iter()
        .filter_map(|dev| {
            let id = dev.id.trim();
            if id.is_empty() || id == "auto" || id == "null" || id.starts_with("null/") {
                return None;
            }
            let desc = dev.description.trim();
            Some(AudioDevice {
                id: id.to_string(),
                description: if desc.is_empty() {
                    id.to_string()
                } else {
                    desc.to_string()
                },
                supports_exclusive: supports_exclusive_device(os, id),
            })
        })
        .collect()
}

fn is_cgnat_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0b1100_0000) == 64
}

fn is_lan_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || is_cgnat_ipv4(ip)
}

fn discover_primary_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 80)))
        .ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if is_lan_ipv4(ip) => Some(ip),
        _ => None,
    }
}

pub fn resolve_network_for_server(server_url: &str) -> Result<(Ipv4Addr, Ipv4Addr), String> {
    let url = Url::parse(server_url)
        .map_err(|err| format!("Invalid server URL for local audio endpoint: {err}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| "Server URL has no host.".to_string())?;
    let port = url.port_or_known_default().unwrap_or(80);

    let host_owned = host.to_string();
    let (dns_tx, dns_rx) = mpsc::channel();
    thread::spawn(move || {
        let res = (host_owned.as_str(), port).to_socket_addrs().map(|addrs| {
            addrs.into_iter().find_map(|addr| match addr {
                SocketAddr::V4(v4) => Some(v4),
                SocketAddr::V6(_) => None,
            })
        });
        let _ = dns_tx.send(res);
    });

    let server_v4 = match dns_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(Some(v4))) => v4,
        Ok(Ok(None)) => {
            return Err(format!(
                "Server host {host} has no IPv4 address for local audio endpoint mode."
            ));
        }
        Ok(Err(err)) => {
            return Err(format!("Could not resolve server host {host}: {err}"));
        }
        Err(_) => {
            return Err(format!("Timed out resolving server host {host}."));
        }
    };

    let sock = UdpSocket::bind("0.0.0.0:0")
        .map_err(|err| format!("Could not open UDP socket for route lookup: {err}"))?;
    sock.connect(server_v4)
        .map_err(|err| format!("Could not determine local route to server {server_v4}: {err}"))?;
    let local_v4 = match sock
        .local_addr()
        .map_err(|err| format!("Could not read local socket address: {err}"))?
        .ip()
    {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(_) => return Err("Local route to server is not IPv4.".into()),
    };

    if local_v4.is_loopback() {
        // Tacet's URL validator requires a private LAN IP even when both
        // processes run on the same host.
        if let Some(lan_ip) = discover_primary_lan_ipv4() {
            return Ok((lan_ip, lan_ip));
        }
        return Err(
            "Server is on loopback and no private LAN IPv4 interface was found for local endpoint mode."
                .into(),
        );
    }

    if !is_lan_ipv4(local_v4) {
        return Err(format!(
            "Native local audio requires a local LAN route (current interface IP: {local_v4})."
        ));
    }

    Ok((local_v4, *server_v4.ip()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_output_devices_and_filters_synthetic_entries() {
        let raw = vec![
            OutputDevice {
                id: "auto".into(),
                description: "System default output".into(),
                is_default: true,
            },
            OutputDevice {
                id: "coreaudio/BuiltInSpeakerDevice".into(),
                description: "MacBook Pro Speakers".into(),
                is_default: true,
            },
            OutputDevice {
                id: "coreaudio/AppleUSBAudioEngine:DAC:1".into(),
                description: "AudioQuest DragonFly Black v1.5".into(),
                is_default: false,
            },
            OutputDevice {
                id: "null".into(),
                description: "Null output".into(),
                is_default: false,
            },
        ];
        let devices = map_output_devices(raw, "macos");
        assert_eq!(
            devices,
            vec![
                AudioDevice {
                    id: "coreaudio/BuiltInSpeakerDevice".into(),
                    description: "MacBook Pro Speakers".into(),
                    supports_exclusive: true,
                },
                AudioDevice {
                    id: "coreaudio/AppleUSBAudioEngine:DAC:1".into(),
                    description: "AudioQuest DragonFly Black v1.5".into(),
                    supports_exclusive: true,
                },
            ]
        );
    }

    #[test]
    fn exclusive_support_matches_tacet_audio_rules() {
        assert!(supports_exclusive_device("macos", "coreaudio/BuiltIn"));
        assert!(supports_exclusive_device(
            "macos",
            "coreaudio_exclusive/DAC"
        ));
        assert!(!supports_exclusive_device("macos", "coreaudio/default"));
        assert!(!supports_exclusive_device("macos", "avfoundation/BuiltIn"));
        assert!(supports_exclusive_device("windows", "wasapi/{abc}"));
        assert!(!supports_exclusive_device("windows", "wasapi/default"));
        assert!(supports_exclusive_device("linux", "alsa/hw:CARD=DAC,DEV=0"));
        assert!(!supports_exclusive_device("linux", "alsa/default"));
        assert!(!supports_exclusive_device("linux", "pipewire/default"));
    }

    #[test]
    fn allows_private_link_local_and_tailscale_cgnat_ipv4() {
        assert!(is_lan_ipv4(Ipv4Addr::new(192, 168, 1, 32)));
        assert!(is_lan_ipv4(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(is_lan_ipv4(Ipv4Addr::new(172, 16, 4, 2)));
        assert!(is_lan_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_lan_ipv4(Ipv4Addr::new(100, 88, 248, 12)));
        assert!(is_lan_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_lan_ipv4(Ipv4Addr::new(100, 63, 255, 255)));
        assert!(!is_lan_ipv4(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_lan_ipv4(Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!is_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
    }
}
