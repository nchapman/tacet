//! mDNS discovery for Google Cast devices, including cast groups.
//!
//! A cast group is advertised as its own `_googlecast._tcp` service
//! (`Google-Cast-Group-*`, `md=Google Cast Group`), hosted by the group's
//! leader: same IP as the leader, different port. Deduping by IP would drop
//! whichever of the two entries (individual device vs group) resolves
//! second, making group zones flicker in and out of the zone list. We
//! dedupe by service instance name instead, which is unique per device and
//! per group.
//!
//! This replaces `oxicast::discovery`, whose IP-level dedupe has the same
//! flaw (oxicast 0.0.5, `seen.insert(ip)`).

use std::collections::HashSet;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};

const CAST_SERVICE_TYPE: &str = "_googlecast._tcp.local.";

/// A Cast service resolved from mDNS: a physical device or a cast group.
#[derive(Debug, Clone)]
pub struct CastServiceInfo {
    pub name: String,
    pub ip: IpAddr,
    pub port: u16,
    pub model: Option<String>,
    pub uuid: Option<String>,
}

/// Browse `_googlecast._tcp` for `timeout`, returning every distinct service.
///
/// Blocks the calling thread; call via `tokio::task::spawn_blocking`.
pub async fn discover_services(timeout: Duration) -> Vec<CastServiceInfo> {
    tokio::task::spawn_blocking(move || discover_blocking(timeout))
        .await
        .unwrap_or_default()
}

/// Turn a resolved mDNS service into a [`CastServiceInfo`], or None when it
/// has no IPv4 address or was already seen. Deduplicates via `seen`.
fn resolve_cast_service(
    info: &ResolvedService,
    seen: &mut HashSet<String>,
) -> Option<CastServiceInfo> {
    let addr = *info.get_addresses_v4().iter().next()?;
    let ip = IpAddr::V4(addr);
    if !seen.insert(info.get_fullname().to_string()) {
        return None;
    }
    let name = info
        .get_property_val_str("fn")
        .unwrap_or(info.get_fullname())
        .to_string();
    tracing::debug!(name, %ip, port = info.get_port(), "cast device discovered");
    Some(CastServiceInfo {
        name,
        ip,
        port: info.get_port(),
        model: info.get_property_val_str("md").map(String::from),
        uuid: info.get_property_val_str("id").map(String::from),
    })
}

/// Start the mDNS daemon and begin browsing for Cast services.
/// Returns None (and shuts the daemon down) when either step fails.
fn start_cast_browse() -> Option<(ServiceDaemon, mdns_sd::Receiver<ServiceEvent>)> {
    let mdns = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            tracing::debug!(error = %e, "cast mDNS daemon failed");
            return None;
        }
    };
    match mdns.browse(CAST_SERVICE_TYPE) {
        Ok(receiver) => Some((mdns, receiver)),
        Err(e) => {
            tracing::debug!(error = %e, "cast mDNS browse failed");
            let _ = mdns.shutdown();
            None
        }
    }
}

fn discover_blocking(timeout: Duration) -> Vec<CastServiceInfo> {
    let Some((mdns, receiver)) = start_cast_browse() else {
        return Vec::new();
    };

    let mut seen: HashSet<String> = HashSet::new();
    let mut devices = Vec::new();
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                if let Some(device) = resolve_cast_service(&info, &mut seen) {
                    devices.push(device);
                }
            }
            Ok(_) => {}
            Err(e) => {
                let msg = format!("{e:?}");
                if msg.contains("Timeout") {
                    continue;
                }
                tracing::debug!(error = %msg, "cast mDNS browse error");
                break;
            }
        }
    }

    let _ = mdns.shutdown();
    devices
}
