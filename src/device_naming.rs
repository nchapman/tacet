//! Server-owned device naming for remote players.
//!
//! The name shown to *every* viewer must be absolute and machine-meaningful, so
//! it is resolved on the server with a fixed precedence and only then overridable
//! by the user. The pure resolvers here are unit-tested; the networked reverse-DNS
//! lookup is best-effort (many LANs have no PTR records) and runs off the async
//! path.

use std::net::IpAddr;

/// Precedence for a player's *derived* (non-override) name:
/// OS hostname (desktop, sent by the client) → reverse-DNS of the registration
/// peer IP → UA-derived browser name → zone id. Empty/whitespace inputs are skipped.
pub fn derive_player_name(
    hostname: Option<&str>,
    reverse: Option<&str>,
    ua_name: &str,
    zone_id: &str,
) -> String {
    let present = |s: &str| {
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    hostname
        .and_then(present)
        .or_else(|| reverse.and_then(present))
        .or_else(|| present(ua_name))
        .unwrap_or_else(|| zone_id.to_string())
}

/// Final effective name: the user's explicit override always wins; otherwise the
/// derived name; otherwise the zone id as a last resort.
pub fn effective_name(override_name: Option<&str>, derived: &str, zone_id: &str) -> String {
    if let Some(n) = override_name.map(str::trim).filter(|s| !s.is_empty()) {
        return n.to_string();
    }
    let d = derived.trim();
    if d.is_empty() {
        zone_id.to_string()
    } else {
        d.to_string()
    }
}

/// Whether a reverse-DNS lookup is worth attempting for a peer address: only
/// private LAN space (RFC1918 / CGNAT / ULA). Loopback is excluded so a browser
/// or desktop player running on the server's own machine keeps its
/// hostname/UA name rather than becoming "localhost".
pub fn reverse_dns_worthwhile(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            let cgnat = oct[0] == 100 && (oct[1] & 0b1100_0000) == 64; // 100.64/10
            !v4.is_loopback() && (v4.is_private() || cgnat)
        }
        IpAddr::V6(v6) => {
            if let Some(m) = v6.to_ipv4_mapped() {
                return reverse_dns_worthwhile(IpAddr::V4(m));
            }
            let ula = (v6.segments()[0] & 0xfe00) == 0xfc00; // fc00::/7
            !v6.is_loopback() && ula
        }
    }
}

/// Best-effort reverse DNS (PTR) lookup for a host IP. Returns `None` on any
/// failure, non-unix platforms, or non-IP hosts (treat unresolvable as absent).
pub async fn reverse_dns(host: &str) -> Option<String> {
    let ip: IpAddr = host.trim().trim_matches(['[', ']']).parse().ok()?;
    #[cfg(unix)]
    {
        tokio::task::spawn_blocking(move || getnameinfo_ptr(ip))
            .await
            .ok()
            .flatten()
    }
    #[cfg(not(unix))]
    {
        let _ = ip;
        None
    }
}

#[cfg(unix)]
fn getnameinfo_ptr(ip: IpAddr) -> Option<String> {
    use std::ffi::CStr;
    use std::mem::size_of;
    use std::os::raw::c_char;
    use std::ptr;

    let mut buf = [0u8; libc::NI_MAXHOST as usize];
    let rc = unsafe {
        match ip {
            IpAddr::V4(v4) => {
                let mut sa: libc::sockaddr_in = std::mem::zeroed();
                sa.sin_family = libc::AF_INET as libc::sa_family_t;
                sa.sin_addr = libc::in_addr {
                    s_addr: u32::from_ne_bytes(v4.octets()),
                };
                libc::getnameinfo(
                    ptr::addr_of!(sa) as *const libc::sockaddr,
                    size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    buf.as_mut_ptr() as *mut c_char,
                    buf.len() as libc::socklen_t,
                    ptr::null_mut(),
                    0,
                    libc::NI_NAMEREQD,
                )
            }
            IpAddr::V6(v6) => {
                let mut sa: libc::sockaddr_in6 = std::mem::zeroed();
                sa.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                sa.sin6_addr = libc::in6_addr {
                    s6_addr: v6.octets(),
                };
                libc::getnameinfo(
                    ptr::addr_of!(sa) as *const libc::sockaddr,
                    size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    buf.as_mut_ptr() as *mut c_char,
                    buf.len() as libc::socklen_t,
                    ptr::null_mut(),
                    0,
                    libc::NI_NAMEREQD,
                )
            }
        }
    };
    if rc != 0 {
        return None;
    }
    let name = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
        .to_string_lossy()
        .trim_end_matches('.')
        .to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_wins_over_reverse_and_ua() {
        assert_eq!(
            derive_player_name(
                Some("  studio-mac "),
                Some("1-2-3-4.ptr"),
                "Mac Chrome",
                "z1"
            ),
            "studio-mac"
        );
    }

    #[test]
    fn reverse_fills_when_no_hostname() {
        assert_eq!(
            derive_player_name(None, Some("kitchen-tv.local"), "Mac Chrome", "z1"),
            "kitchen-tv.local"
        );
    }

    #[test]
    fn ua_used_when_no_hostname_or_reverse() {
        assert_eq!(
            derive_player_name(None, None, "Windows Firefox", "z1"),
            "Windows Firefox"
        );
    }

    #[test]
    fn blank_inputs_fall_through_to_zone_id() {
        assert_eq!(derive_player_name(Some(""), Some("  "), "", "zid"), "zid");
        assert_eq!(derive_player_name(None, None, "", "zone-x"), "zone-x");
    }

    #[test]
    fn override_beats_derived_and_zone_id_fallback() {
        assert_eq!(
            effective_name(Some("  Living Room  "), "kitchen.local", "z1"),
            "Living Room"
        );
        // Empty/whitespace override is ignored, derived used.
        assert_eq!(
            effective_name(Some("   "), "kitchen.local", "z1"),
            "kitchen.local"
        );
        // No override, no derived -> zone id.
        assert_eq!(effective_name(None, "", "zone-9"), "zone-9");
    }

    #[test]
    fn only_private_lan_peers_are_worth_reversing() {
        use std::net::IpAddr;
        let p = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(reverse_dns_worthwhile(p("192.168.1.20")));
        assert!(reverse_dns_worthwhile(p("10.0.0.5")));
        assert!(reverse_dns_worthwhile(p("100.64.0.1")));
        assert!(reverse_dns_worthwhile(p("fd00::1")));
        assert!(!reverse_dns_worthwhile(p("127.0.0.1"))); // loopback keeps UA/hostname
        assert!(!reverse_dns_worthwhile(p("203.0.113.7"))); // TEST-NET (used in tests)
        assert!(!reverse_dns_worthwhile(p("8.8.8.8")));
    }

    #[tokio::test]
    async fn reverse_dns_is_best_effort_and_never_panics() {
        // Non-IP and unroutable/private inputs must yield None, not error or panic.
        assert!(reverse_dns("not-an-ip").await.is_none());
        assert!(reverse_dns("").await.is_none());
        // Loopback may resolve to "localhost" or nothing; we only require it not to panic.
        let _ = reverse_dns("127.0.0.1").await;
    }
}
