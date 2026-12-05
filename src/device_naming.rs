//! Server-owned device naming for remote players.
//!
//! The name shown to *every* viewer must be absolute and machine-meaningful, so
//! it is resolved on the server with a fixed precedence and only then overridable
//! by the user. These resolvers are pure and unit-tested — no network calls.

/// Precedence for a player's *derived* (non-override) name:
/// OS hostname (desktop, sent by the client) → UA-derived browser name → zone id.
/// Empty/whitespace inputs are skipped.
pub fn derive_player_name(hostname: Option<&str>, ua_name: &str, zone_id: &str) -> String {
    let present = |s: &str| {
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    hostname
        .and_then(present)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_wins_over_ua() {
        assert_eq!(
            derive_player_name(Some("  studio-mac "), "Mac Chrome", "z1"),
            "studio-mac"
        );
    }

    #[test]
    fn ua_used_when_no_hostname() {
        assert_eq!(
            derive_player_name(None, "Windows Firefox", "z1"),
            "Windows Firefox"
        );
    }

    #[test]
    fn blank_inputs_fall_through_to_zone_id() {
        assert_eq!(derive_player_name(Some(""), "", "zid"), "zid");
        assert_eq!(derive_player_name(None, "", "zone-x"), "zone-x");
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
}
