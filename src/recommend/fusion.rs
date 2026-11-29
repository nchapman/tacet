//! Candidate ranking on top of `tacet-rec` fixed-background z-scores with graceful
//! fallback (Sonic / Qobuz rank) and optional per-candidate additive boosts.

/// Soft bounds for fallback signals (Sonic / Qobuz) so noisy fallbacks stay well-behaved.
const FALLBACK_Z_MIN: f32 = -4.0;
const FALLBACK_Z_MAX: f32 = 5.0;

/// Damping applied to unmapped fallback items (Sonic / Qobuz rank) when `tacet-rec`
/// is actively scoring the rest of the candidate pool.
const FALLBACK_DAMPING_WHEN_REC_ACTIVE: f32 = 0.5;

/// Signals for ranking a single candidate item.
#[derive(Debug, Clone, Default)]
pub struct RankSignal {
    /// Primary oracle score from `tacet-rec` (fixed-background z-score).
    pub rec_z: Option<f32>,
    /// Fallback score from `SonicIndex` when `tacet-rec` has no score for this item.
    pub sonic_z: Option<f32>,
    /// Fallback zero-based rank from Qobuz (`0` = top) when `tacet-rec` has no score.
    pub qobuz_rank: Option<usize>,
    /// Optional additive boost (positive or negative) applied on top of the base score.
    pub boost: f32,
}

#[derive(Debug, Clone)]
pub struct RankedScore {
    pub score: f32,
    pub sources: Vec<&'static str>,
}

/// Computes a fixed-background z-score without clamping high-sigma true matches.
pub fn z_score(raw: f32, bg_mean: f32, bg_std: f32) -> f32 {
    if !raw.is_finite() {
        return 0.0;
    }
    let std = if bg_std.is_finite() && bg_std > 1e-4 {
        bg_std
    } else {
        1.0
    };
    (raw - bg_mean) / std
}

/// Converts a zero-based Qobuz rank into the shared z-score scale:
/// rank 0 → `+2.0`, rank 10 → `+0.90`, rank 25 → `+0.27`.
pub fn qobuz_rank_z(rank: usize) -> f32 {
    2.0 * (-0.08 * rank as f32).exp()
}

/// Ranks a candidate using `tacet-rec` as the primary oracle whenever present,
/// falling back to Sonic / Qobuz rank only for items `tacet-rec` cannot score.
/// `input.boost` (positive or negative) is always applied on top.
pub fn rank_score(input: &RankSignal, rec_active: bool) -> RankedScore {
    let boost = if input.boost.is_finite() {
        input.boost
    } else {
        0.0
    };

    if let Some(z) = input.rec_z
        && z.is_finite()
    {
        return RankedScore {
            score: z + boost,
            sources: vec!["recommender"],
        };
    }

    let mut sum = 0.0f32;
    let mut count = 0u32;
    let mut sources = Vec::with_capacity(2);

    if let Some(z) = input.sonic_z
        && z.is_finite()
    {
        sum += z.clamp(FALLBACK_Z_MIN, FALLBACK_Z_MAX);
        count += 1;
        sources.push("sonic");
    }

    if let Some(rank) = input.qobuz_rank {
        sum += qobuz_rank_z(rank);
        count += 1;
        sources.push("qobuz");
    }

    let fallback = if count > 0 {
        let avg = sum / count as f32;
        if rec_active {
            avg * FALLBACK_DAMPING_WHEN_REC_ACTIVE
        } else {
            avg
        }
    } else {
        0.0
    };

    RankedScore {
        score: fallback + boost,
        sources,
    }
}

/// Discount applied when an album or track misses its exact `ReleaseGroup`/`Recording` table
/// and falls back to the coarser `Artist` embedding table, preventing unmapped singles/EPs
/// from outscoring exact studio albums or recordings.
pub(crate) const ARTIST_FALLBACK_Z_SCALE: f32 = 0.82;

pub(crate) fn discount_artist_fallback_z(z: f32) -> f32 {
    if z > 0.0 {
        z * ARTIST_FALLBACK_Z_SCALE
    } else {
        z
    }
}

/// Normalizes an artist or title string for lightweight deduplication when `tacet-rec` is offline.
pub fn norm_key(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rec_score_leads_regardless_of_sonic_or_qobuz_fallback() {
        let a = rank_score(
            &RankSignal {
                rec_z: Some(2.5),
                sonic_z: Some(-2.0),
                qobuz_rank: None,
                boost: 0.0,
            },
            true,
        );
        let b = rank_score(
            &RankSignal {
                rec_z: Some(2.0),
                sonic_z: Some(5.0),
                qobuz_rank: Some(0),
                boost: 0.0,
            },
            true,
        );
        assert!(a.score > b.score);
        assert_eq!(a.sources, vec!["recommender"]);
    }

    #[test]
    fn positive_and_negative_boosts_shift_rank() {
        let base = rank_score(
            &RankSignal {
                rec_z: Some(2.0),
                boost: 0.0,
                ..Default::default()
            },
            true,
        );
        let boosted = rank_score(
            &RankSignal {
                rec_z: Some(2.0),
                boost: 0.5,
                ..Default::default()
            },
            true,
        );
        let penalized = rank_score(
            &RankSignal {
                rec_z: Some(2.0),
                boost: -0.75,
                ..Default::default()
            },
            true,
        );
        assert!((boosted.score - (base.score + 0.5)).abs() < 1e-6);
        assert!((penalized.score - (base.score - 0.75)).abs() < 1e-6);
    }

    #[test]
    fn fallback_works_when_rec_missing_and_dampens_when_rec_active() {
        let offline = rank_score(
            &RankSignal {
                qobuz_rank: Some(0),
                ..Default::default()
            },
            false,
        );
        let active = rank_score(
            &RankSignal {
                qobuz_rank: Some(0),
                ..Default::default()
            },
            true,
        );
        assert!((offline.score - 2.0).abs() < 1e-5);
        assert!((active.score - 1.0).abs() < 1e-5);
        assert_eq!(active.sources, vec!["qobuz"]);
    }

    #[test]
    fn z_score_preserves_high_sigma_order_and_handles_zero_std() {
        assert!(z_score(0.95, 0.0, 0.05) > z_score(0.80, 0.0, 0.05));
        assert!((z_score(0.5, 0.5, 0.0)).abs() < 1e-6);
    }
}
