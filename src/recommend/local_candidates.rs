//! Shared local-candidate generation primitives.
//!
//! These score a pre-resolved local row index against a `tacet-rec` query and select the
//! top-K, and are reused by playlist suggestions, Radio, and the Similar shelves so any
//! optimization to the scoring/selection path benefits every surface. Callers map the
//! returned z-scores onto their own relevance scale and apply their own exclusions/hydration.

use tacet_rec::{EntityTable, RecommenderEngine, RerankOptions, ResolvedQuery};

use super::fusion::{discount_artist_fallback_z, z_score};

/// Fixed-background z-scores for `rows` scored on `table` against `query` (no discount).
pub fn score_table_z(
    engine: &RecommenderEngine,
    table: EntityTable,
    rows: &[usize],
    query: &ResolvedQuery,
    opts: &RerankOptions,
) -> Vec<f32> {
    if rows.is_empty() {
        return Vec::new();
    }
    let batch = engine.score_table_rows(table, rows, query, opts);
    batch
        .scores
        .iter()
        .map(|&s| z_score(s, batch.bg_mean, batch.bg_std))
        .collect()
}

/// Writes z-scores into `scores` (indexed by entry position) for a primary embedding table
/// plus an `Artist` fallback table. Positive Artist-fallback z is discounted so items missing
/// their exact table don't outscore exact matches. `scores` must be pre-sized to the entry
/// count; positions not covered by either table are left untouched.
#[expect(clippy::too_many_arguments)]
pub fn score_local_index(
    engine: &RecommenderEngine,
    primary_table: EntityTable,
    primary_rows: &[usize],
    primary_pos: &[usize],
    fallback_rows: &[usize],
    fallback_pos: &[usize],
    query: &ResolvedQuery,
    opts: &RerankOptions,
    scores: &mut [f32],
) {
    let pz = score_table_z(engine, primary_table, primary_rows, query, opts);
    for (k, &pos) in primary_pos.iter().enumerate() {
        scores[pos] = pz[k];
    }
    let fz = score_table_z(engine, EntityTable::Artist, fallback_rows, query, opts);
    for (k, &pos) in fallback_pos.iter().enumerate() {
        scores[pos] = discount_artist_fallback_z(fz[k]);
    }
}

/// Returns the top-`k` finite scores as `(position, z)` pairs, descending. Uses partial
/// selection to avoid an O(N log N) full sort on large libraries, then sorts only the winners.
pub fn top_k_positions(scores: &[f32], k: usize) -> Vec<(usize, f32)> {
    let mut ranked: Vec<(usize, f32)> = scores
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_finite())
        .map(|(i, &s)| (i, s))
        .collect();
    if k == 0 {
        return Vec::new();
    }
    if ranked.len() > k {
        ranked.select_nth_unstable_by(k, |a, b| b.1.total_cmp(&a.1));
        ranked.truncate(k);
    }
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_k_selects_highest_finite_scores_descending() {
        let scores = [0.1, f32::NEG_INFINITY, 0.9, 0.5, f32::NAN, 0.7];
        let top = top_k_positions(&scores, 3);
        assert_eq!(top, vec![(2, 0.9), (5, 0.7), (3, 0.5)]);
    }

    #[test]
    fn top_k_handles_zero_and_oversized_requests() {
        let scores = [0.2, 0.8];
        assert!(top_k_positions(&scores, 0).is_empty());
        assert_eq!(top_k_positions(&scores, 10), vec![(1, 0.8), (0, 0.2)]);
        assert!(top_k_positions(&[], 5).is_empty());
    }
}
