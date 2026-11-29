//! Fixed-background z-score fusion and Bayesian shrinkage across recommendation signals.
//!
//! All signal families (`tacet-rec`, `SonicIndex`, Qobuz rank priors) are mapped onto a
//! common fixed-background z-score scale so adding/removing Qobuz or scaling the local
//! library never shifts thresholds or biases toward local-only candidates.

/// Z-score clamp bounds to prevent a single noisy/outlier signal from dominating fusion.
const Z_MIN: f32 = -4.0;
const Z_MAX: f32 = 5.0;

/// Bayesian shrinkage constant in the denominator (`sum(w*c*z) / (sum(w*c) + SHRINK_K)`).
/// Pulls low-confidence matches gently toward 0 instead of amplifying noisy z-scores.
const SHRINK_K: f32 = 0.15;

/// Symmetric consensus bonus applied when two independent signals agree positively.
const CONSENSUS_SCALE: f32 = 0.18;
const CONSENSUS_CAP: f32 = 0.30;

/// Relative weights for the active signal families.
#[derive(Debug, Clone, Copy)]
pub struct FusionWeights {
    pub rec: f32,
    pub sonic: f32,
    pub qobuz: f32,
}

impl FusionWeights {
    /// Album and artist similarity: catalog taste (`tacet-rec`) leads, Qobuz co-listening
    /// reinforces strongly, and averaged album/artist sonic centroids act as a lighter texture nudge.
    pub const ENTITY: Self = Self {
        rec: 0.55,
        sonic: 0.15,
        qobuz: 0.30,
    };

    /// Track similarity and Radio: balanced taste + acoustic cohesion + Qobuz radio prior.
    pub const TRACK: Self = Self {
        rec: 0.45,
        sonic: 0.35,
        qobuz: 0.20,
    };
}

/// Signals available for one candidate item.
#[derive(Debug, Clone, Default)]
pub struct SignalInput {
    /// `(z_rec, conf_rec)` where `conf_rec = conf_seed * conf_cand`.
    pub rec: Option<(f32, f32)>,
    /// `(z_sonic, conf_sonic)` from fixed-background `SonicIndex` similarity.
    pub sonic: Option<(f32, f32)>,
    /// Zero-based rank from a Qobuz endpoint (`0` = top Qobuz recommendation).
    pub qobuz_rank: Option<usize>,
    /// Optional `[0, 1]` genre/metadata overlap used as a gentle fallback tie-breaker.
    pub genre_overlap: f32,
}

#[derive(Debug, Clone)]
pub struct FusedScore {
    pub score: f32,
    pub sources: Vec<&'static str>,
}

/// Computes a clamped fixed-background z-score.
pub fn z_score(raw: f32, bg_mean: f32, bg_std: f32) -> f32 {
    if !raw.is_finite() {
        return 0.0;
    }
    let std = if bg_std.is_finite() && bg_std > 1e-4 {
        bg_std
    } else {
        1.0
    };
    ((raw - bg_mean) / std).clamp(Z_MIN, Z_MAX)
}

/// Converts a zero-based Qobuz rank into the shared z-score scale:
/// rank 0 → `+2.0`, rank 10 → `+0.90`, rank 25 → `+0.27`.
pub fn qobuz_rank_z(rank: usize) -> f32 {
    2.0 * (-0.08 * rank as f32).exp()
}

/// Fuses any subset of present signals with confidence-weighted Bayesian shrinkage
/// and a symmetric consensus bonus when >= 2 independent signals agree positively.
pub fn fuse_signals(input: &SignalInput, weights: FusionWeights) -> FusedScore {
    let mut num = 0.0f32;
    let mut den = 0.0f32;
    let mut active_z: Vec<f32> = Vec::with_capacity(3);
    let mut sources: Vec<&'static str> = Vec::with_capacity(3);

    if let Some((z, conf)) = input.rec {
        let c = conf.clamp(0.0, 1.0);
        if c > 0.0 && z.is_finite() {
            let zc = z.clamp(Z_MIN, Z_MAX);
            let w = weights.rec * c;
            num += w * zc;
            den += w;
            active_z.push(zc);
            sources.push("recommender");
        }
    }

    if let Some((z, conf)) = input.sonic {
        let c = conf.clamp(0.0, 1.0);
        if c > 0.0 && z.is_finite() {
            let zc = z.clamp(Z_MIN, Z_MAX);
            let w = weights.sonic * c;
            num += w * zc;
            den += w;
            active_z.push(zc);
            sources.push("sonic");
        }
    }

    if let Some(rank) = input.qobuz_rank {
        let zc = qobuz_rank_z(rank);
        let w = weights.qobuz;
        num += w * zc;
        den += w;
        active_z.push(zc);
        sources.push("qobuz");
    }

    let base = if den > 0.0 {
        num / (den + SHRINK_K)
    } else {
        0.4 * input.genre_overlap.clamp(0.0, 1.0)
    };

    // Symmetric consensus bonus: rewards agreement between ANY two independent signals
    // (Rec+Sonic, Rec+Qobuz, Sonic+Qobuz) equally so neither local nor Qobuz items get
    // an asymmetric advantage.
    let consensus = if active_z.len() >= 2 {
        active_z.sort_by(|a, b| b.total_cmp(a));
        let second_best = active_z[1].max(0.0);
        (CONSENSUS_SCALE * second_best).min(CONSENSUS_CAP)
    } else {
        0.0
    };

    let genre_nudge = if den > 0.0 {
        0.05 * input.genre_overlap.clamp(0.0, 1.0)
    } else {
        0.0
    };

    FusedScore {
        score: base + consensus + genre_nudge,
        sources,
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
    fn bayesian_shrinkage_dampens_low_confidence_rec_signal() {
        let high = fuse_signals(
            &SignalInput {
                rec: Some((2.5, 1.0)),
                ..Default::default()
            },
            FusionWeights::ENTITY,
        );
        let low = fuse_signals(
            &SignalInput {
                rec: Some((2.5, 0.20)),
                ..Default::default()
            },
            FusionWeights::ENTITY,
        );
        assert!(high.score > low.score * 1.5);
    }

    #[test]
    fn consensus_bonus_is_symmetric_across_signal_pairs() {
        let w = FusionWeights {
            rec: 0.40,
            sonic: 0.40,
            qobuz: 0.40,
        };
        let rec_sonic = fuse_signals(
            &SignalInput {
                rec: Some((2.0, 1.0)),
                sonic: Some((2.0, 1.0)),
                ..Default::default()
            },
            w,
        );
        let rec_qobuz = fuse_signals(
            &SignalInput {
                rec: Some((2.0, 1.0)),
                qobuz_rank: Some(0), // qobuz_rank_z(0) == 2.0
                ..Default::default()
            },
            w,
        );
        assert!((rec_sonic.score - rec_qobuz.score).abs() < 1e-5);
        assert_eq!(rec_sonic.sources, vec!["recommender", "sonic"]);
        assert_eq!(rec_qobuz.sources, vec!["recommender", "qobuz"]);
    }

    #[test]
    fn cold_genre_seed_lets_strong_qobuz_or_sonic_lead() {
        // Seed resolved only via coarse genre fallback (conf_seed = 0.20)
        let weak_rec_only = fuse_signals(
            &SignalInput {
                rec: Some((2.0, 0.20)),
                ..Default::default()
            },
            FusionWeights::ENTITY,
        );
        let strong_qobuz = fuse_signals(
            &SignalInput {
                qobuz_rank: Some(0),
                ..Default::default()
            },
            FusionWeights::ENTITY,
        );
        let strong_sonic = fuse_signals(
            &SignalInput {
                sonic: Some((2.0, 1.0)),
                ..Default::default()
            },
            FusionWeights::ENTITY,
        );
        assert!(strong_qobuz.score > weak_rec_only.score);
        assert!(strong_sonic.score > weak_rec_only.score);
    }

    #[test]
    fn z_score_clamps_extremes_and_handles_zero_std() {
        assert!((z_score(100.0, 0.0, 1.0) - Z_MAX).abs() < 1e-6);
        assert!((z_score(-100.0, 0.0, 1.0) - Z_MIN).abs() < 1e-6);
        assert!((z_score(0.5, 0.5, 0.0)).abs() < 1e-6);
    }
}
