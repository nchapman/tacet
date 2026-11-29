use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceInfo};

pub const SERVICE_TYPE: &str = "_tacet._tcp.local.";
const HOSTNAME_CMD_TIMEOUT: Duration = Duration::from_millis(500);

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
}
