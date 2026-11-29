use std::collections::HashMap;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceInfo};
use url::Url;

pub const SERVICE_TYPE: &str = "_tacet._tcp.local.";
const HOSTNAME_CMD_TIMEOUT: Duration = Duration::from_millis(500);
const MAGICDNS_ADDR: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100)), 53);
const MAGICDNS_TIMEOUT: Duration = Duration::from_millis(300);

/// Advertises the running Tacet HTTP server over local-network mDNS
/// (`_tacet._tcp.local.`) so desktop clients can discover it automatically.
pub struct MdnsAdvertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl MdnsAdvertiser {
    pub fn start(
        port: u16,
        hostname: &str,
        version: &str,
        server_id: &str,
    ) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| format!("mdns daemon init failed: {e}"))?;
        let service = build_service_info(port, hostname, version, server_id)?;
        let fullname = service.get_fullname().to_string();
        daemon
            .register(service)
            .map_err(|e| format!("mdns service register failed: {e}"))?;
        Ok(Self { daemon, fullname })
    }

    pub fn stop(self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(500));
        }
        if let Ok(rx) = self.daemon.shutdown() {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(500));
        }
    }
}

/// Best-effort local hostname (without trailing `.local`), used for friendly
/// server display names and mDNS host labels.
pub fn system_hostname() -> String {
    if let Some(env_host) = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .and_then(|s| clean_display_hostname(&s))
    {
        return env_host;
    }

    #[cfg(target_os = "linux")]
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname")
        && let Some(host) = clean_display_hostname(&raw)
    {
        return host;
    }

    if let Some(host) = run_hostname_command_bounded(HOSTNAME_CMD_TIMEOUT) {
        return host;
    }

    "tacet".to_string()
}

fn run_hostname_command_bounded(max_wait: Duration) -> Option<String> {
    let mut child = Command::new("hostname")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + max_wait;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut buf = String::new();
                child.stdout.take()?.read_to_string(&mut buf).ok()?;
                return clean_display_hostname(&buf);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub fn clean_display_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    let without_local = trimmed
        .strip_suffix(".local")
        .or_else(|| trimmed.strip_suffix(".LOCAL"))
        .unwrap_or(trimmed)
        .trim();
    if without_local.is_empty() {
        None
    } else {
        Some(without_local.to_string())
    }
}

/// Sanitizes an arbitrary hostname into a valid single DNS label (RFC 1123).
pub fn sanitize_dns_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(63));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == ' ' || ch == '.')
            && !out.is_empty()
            && !out.ends_with('-')
        {
            out.push('-');
        }
        if out.len() >= 63 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "tacet".to_string()
    } else {
        trimmed.to_string()
    }
}

fn build_service_info(
    port: u16,
    hostname: &str,
    version: &str,
    server_id: &str,
) -> Result<ServiceInfo, String> {
    let display = clean_display_hostname(hostname).unwrap_or_else(|| "tacet".to_string());
    let host_label = sanitize_dns_label(&display);
    let host_fqdn = format!("{host_label}.local.");

    // Keep instance name unique across multiple ports on the same host by
    // reserving space for the `tacet-` prefix and `-{port}` suffix inside the
    // 63-byte RFC 1123 DNS label limit.
    let prefix = "tacet-";
    let suffix = format!("-{port}");
    let max_host_len = 63usize.saturating_sub(prefix.len() + suffix.len());
    let truncated_host = host_label
        .get(..host_label.len().min(max_host_len))
        .unwrap_or(&host_label)
        .trim_end_matches('-');
    let instance_name = if truncated_host.is_empty() {
        format!("tacet{suffix}")
    } else {
        format!("{prefix}{truncated_host}{suffix}")
    };

    let mut props = HashMap::new();
    props.insert("version".to_string(), version.to_string());
    props.insert("api".to_string(), "1".to_string());
    props.insert("name".to_string(), display);
    props.insert("id".to_string(), server_id.to_string());

    let info = ServiceInfo::new(SERVICE_TYPE, &instance_name, &host_fqdn, "", port, props)
        .map_err(|e| format!("invalid mdns service info: {e}"))?
        .enable_addr_auto();
    Ok(info)
}

/// Detects this server's Tailscale URL without invoking the `tailscale` CLI,
/// so it works inside Docker (`network_mode: host` or `service:tailscale`
/// sidecars) as well as native macOS/Linux/Windows hosts.
///
/// Priority:
/// 1. Explicit `TACET_TAILSCALE_URL` env var (for bridge-mode Docker or `tailscale serve` HTTPS).
/// 2. Local `100.64.0.0/10` Tailscale interface IPv4 resolved via MagicDNS PTR (`100.100.100.100:53`),
///    falling back to `http://<100.x.y.z>:<port>` if MagicDNS is unavailable.
pub fn detect_tailscale_url(port: u16) -> Option<String> {
    if let Ok(val) = std::env::var("TACET_TAILSCALE_URL") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            match normalize_tailscale_url(trimmed) {
                Some(normalized) => return Some(normalized),
                None => {
                    tracing::warn!(
                        value = %trimmed,
                        "ignoring invalid TACET_TAILSCALE_URL (expected http:// or https:// URL without credentials, query, or fragment)"
                    );
                    return None;
                }
            }
        }
    }

    let ifaces = if_addrs::get_if_addrs().ok()?;
    let candidates: Vec<(String, Ipv4Addr)> = ifaces
        .into_iter()
        .filter_map(|iface| match iface.addr.ip() {
            std::net::IpAddr::V4(v4) => Some((iface.name, v4)),
            _ => None,
        })
        .collect();
    let ip = pick_tailscale_ipv4(&candidates)?;

    if let Some(dns) = lookup_magicdns_ptr(ip, MAGICDNS_ADDR, MAGICDNS_TIMEOUT) {
        Some(format!("http://{dns}:{port}"))
    } else {
        Some(format!("http://{ip}:{port}"))
    }
}

pub fn normalize_tailscale_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || (url.path() != "/" && !url.path().is_empty())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_string())
}

fn is_tailscale_cgnat_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0b1100_0000) == 64
}

fn pick_tailscale_ipv4(candidates: &[(String, Ipv4Addr)]) -> Option<Ipv4Addr> {
    candidates
        .iter()
        .filter(|(_, ip)| is_tailscale_cgnat_v4(*ip))
        .min_by_key(|(name, ip)| {
            let lower = name.to_ascii_lowercase();
            let rank = if lower.starts_with("tailscale") {
                0
            } else if lower.starts_with("utun") || lower.starts_with("wg") {
                1
            } else {
                2
            };
            (rank, ip.octets())
        })
        .map(|(_, ip)| *ip)
}

fn lookup_magicdns_ptr(ip: Ipv4Addr, dns_server: SocketAddr, max_wait: Duration) -> Option<String> {
    let tx_id: u16 = rand::random();
    let query = build_ptr_query(ip, tx_id);
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.set_read_timeout(Some(max_wait)).ok()?;
    sock.set_write_timeout(Some(max_wait)).ok()?;
    sock.send_to(&query, dns_server).ok()?;

    let mut buf = [0u8; 512];
    let (len, from) = sock.recv_from(&mut buf).ok()?;
    if from != dns_server {
        return None;
    }
    parse_ptr_response(&buf[..len], tx_id)
}

fn build_ptr_query(ip: Ipv4Addr, tx_id: u16) -> Vec<u8> {
    let [a, b, c, d] = ip.octets();
    let qname = format!("{d}.{c}.{b}.{a}.in-addr.arpa");
    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&[0x01, 0x00]); // RD=1
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    pkt.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // AN/NS/AR = 0
    for label in qname.split('.') {
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0); // root label
    pkt.extend_from_slice(&12u16.to_be_bytes()); // QTYPE = PTR
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    pkt
}

fn parse_ptr_response(pkt: &[u8], expected_tx_id: u16) -> Option<String> {
    if pkt.len() < 12 {
        return None;
    }
    let tx_id = u16::from_be_bytes([pkt[0], pkt[1]]);
    if tx_id != expected_tx_id {
        return None;
    }
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    let is_response = (flags & 0x8000) != 0;
    let rcode = flags & 0x000F;
    if !is_response || rcode != 0 {
        return None;
    }

    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    let mut pos = 12;

    for _ in 0..qdcount {
        let (_, next) = read_dns_name(pkt, pos)?;
        pos = next.checked_add(4)?; // QTYPE + QCLASS
        if pos > pkt.len() {
            return None;
        }
    }

    for _ in 0..ancount {
        let (_, next) = read_dns_name(pkt, pos)?;
        let header_end = next.checked_add(10)?;
        if header_end > pkt.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let rclass = u16::from_be_bytes([pkt[next + 2], pkt[next + 3]]);
        let rdlength = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
        let rdata_start = header_end;
        let rdata_end = rdata_start.checked_add(rdlength)?;
        if rdata_end > pkt.len() {
            return None;
        }
        if rtype == 12 && rclass == 1 {
            let (name, _) = read_dns_name(pkt, rdata_start)?;
            if is_valid_dns_hostname(&name) {
                return Some(name);
            }
        }
        pos = rdata_end;
    }
    None
}

fn read_dns_name(pkt: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut next_after_name = None;
    let mut jumps = 0u8;

    loop {
        let len = *pkt.get(pos)?;
        if len == 0 {
            let end = pos + 1;
            return Some((labels.join("."), next_after_name.unwrap_or(end)));
        }
        if (len & 0xC0) == 0xC0 {
            jumps = jumps.checked_add(1)?;
            if jumps > 16 {
                return None;
            }
            let b2 = *pkt.get(pos + 1)?;
            let ptr = (((len & 0x3F) as usize) << 8) | (b2 as usize);
            if ptr >= pkt.len() {
                return None;
            }
            if next_after_name.is_none() {
                next_after_name = Some(pos + 2);
            }
            pos = ptr;
            continue;
        }
        if (len & 0xC0) != 0 {
            return None;
        }
        let label_start = pos + 1;
        let label_end = label_start.checked_add(len as usize)?;
        let label_bytes = pkt.get(label_start..label_end)?;
        let label = std::str::from_utf8(label_bytes).ok()?.to_ascii_lowercase();
        labels.push(label);
        pos = label_end;
    }
}

fn is_valid_dns_hostname(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 253 || raw.contains("..") {
        return false;
    }
    raw.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_and_sanitizes_hostnames_for_mdns() {
        assert_eq!(
            clean_display_hostname("Mac-Studio.local.\n"),
            Some("Mac-Studio".to_string())
        );
        assert_eq!(clean_display_hostname("   "), None);
        assert_eq!(sanitize_dns_label("Nick's Mac Studio!"), "nicks-mac-studio");
        assert_eq!(sanitize_dns_label("nas.home.arpa"), "nas-home-arpa");
        assert_eq!(sanitize_dns_label("---"), "tacet");
    }

    #[test]
    fn builds_valid_mdns_service_info_with_txt_records() {
        let info = build_service_info(4320, "music-nas.local", "0.11.0", "srv-123").unwrap();
        assert_eq!(info.get_port(), 4320);
        assert!(info.is_addr_auto());
        assert_eq!(info.get_hostname(), "music-nas.local.");
        assert_eq!(info.get_property_val_str("version"), Some("0.11.0"));
        assert_eq!(info.get_property_val_str("api"), Some("1"));
        assert_eq!(info.get_property_val_str("name"), Some("music-nas"));
        assert_eq!(info.get_property_val_str("id"), Some("srv-123"));

        // Long hostnames must still preserve the port suffix within the 63-byte DNS label limit.
        let long_host = "a".repeat(80);
        let long_info = build_service_info(4321, &long_host, "0.11.0", "srv-456").unwrap();
        let fullname = long_info.get_fullname();
        let label = fullname.split('.').next().unwrap();
        assert!(label.len() <= 63);
        assert!(label.ends_with("-4321"));
    }

    #[test]
    fn picks_tailscale_cgnat_ipv4_preferring_tailscale_interface() {
        let candidates = vec![
            ("eth0".to_string(), Ipv4Addr::new(192, 168, 1, 42)),
            ("utun4".to_string(), Ipv4Addr::new(100, 88, 10, 9)),
            ("tailscale0".to_string(), Ipv4Addr::new(100, 64, 0, 5)),
        ];
        assert_eq!(
            pick_tailscale_ipv4(&candidates),
            Some(Ipv4Addr::new(100, 64, 0, 5))
        );
        assert_eq!(
            pick_tailscale_ipv4(&[("eth0".to_string(), Ipv4Addr::new(192, 168, 1, 42))]),
            None
        );
    }

    #[test]
    fn normalizes_and_validates_explicit_tailscale_url() {
        assert_eq!(
            normalize_tailscale_url("https://kamek.tail94dbe.ts.net/"),
            Some("https://kamek.tail94dbe.ts.net".into())
        );
        assert_eq!(
            normalize_tailscale_url("http://100.88.10.5:4320/"),
            Some("http://100.88.10.5:4320".into())
        );
        assert_eq!(normalize_tailscale_url("ftp://kamek.ts.net"), None);
        assert_eq!(
            normalize_tailscale_url("https://user:pass@kamek.ts.net"),
            None
        );
        assert_eq!(normalize_tailscale_url("https://kamek.ts.net?foo=1"), None);
    }

    #[test]
    fn parses_magicdns_ptr_response_with_name_compression() {
        let tx_id = 0x4242;
        let mut resp = build_ptr_query(Ipv4Addr::new(100, 88, 10, 5), tx_id);
        // Flip to QR=1, RCODE=0, ANCOUNT=1
        resp[2] = 0x81;
        resp[3] = 0x80;
        resp[6] = 0x00;
        resp[7] = 0x01;
        // Answer: pointer to question name (0xC00C), PTR, IN, TTL=60
        resp.extend_from_slice(&[0xC0, 0x0C]);
        resp.extend_from_slice(&12u16.to_be_bytes());
        resp.extend_from_slice(&1u16.to_be_bytes());
        resp.extend_from_slice(&60u32.to_be_bytes());
        let mut rdata = Vec::new();
        for label in ["kamek", "tail94dbe", "ts", "net"] {
            rdata.push(label.len() as u8);
            rdata.extend_from_slice(label.as_bytes());
        }
        rdata.push(0);
        resp.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        resp.extend_from_slice(&rdata);

        assert_eq!(
            parse_ptr_response(&resp, tx_id),
            Some("kamek.tail94dbe.ts.net".into())
        );
        assert_eq!(parse_ptr_response(&resp, 0x9999), None);
    }
}
