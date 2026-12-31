//! Repair only albums encountered on a history page. Never fetch or register
//! a historical URL: playlist inputs and old snapshots can contain arbitrary URLs.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use super::AppState;

const REPAIR_WINDOW: Duration = Duration::from_secs(300);
const MAX_REPAIRS: usize = 24;

#[derive(Default)]
pub(super) struct Repairs {
    // None while queued or in flight, then cool down even on provider errors.
    attempts: Mutex<HashMap<(u64, String), Option<Instant>>>,
    lane: tokio::sync::Mutex<()>,
}

fn needs_repair(id: &str, art: &str) -> bool {
    let Some(raw) = id.strip_prefix("qobuz:") else {
        return false;
    };
    !raw.is_empty()
        && raw.len() <= 64
        && raw.bytes().all(|b| b.is_ascii_alphanumeric())
        && (art.is_empty()
            || art.starts_with("https://")
            || art.starts_with("http://")
            || art.starts_with("/media/art/remote"))
}

impl Repairs {
    fn reserve<'a>(
        &self,
        generation: u64,
        rows: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Vec<String> {
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        attempts.retain(|(g, _), at| {
            *g == generation && at.is_none_or(|t| t.elapsed() < REPAIR_WINDOW)
        });
        let mut ids = Vec::new();
        for (id, art) in rows {
            if attempts.len() >= MAX_REPAIRS {
                break;
            }
            if needs_repair(id, art)
                && let std::collections::hash_map::Entry::Vacant(entry) =
                    attempts.entry((generation, id.to_owned()))
            {
                entry.insert(None);
                ids.push(id.to_owned());
            }
        }
        ids
    }

    fn finish(&self, generation: u64, ids: Vec<String>) {
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            if let Some(at) = attempts.get_mut(&(generation, id)) {
                *at = Some(Instant::now());
            }
        }
    }
}

impl AppState {
    pub(super) fn repair_history_art<'a>(
        self: &Arc<Self>,
        rows: impl Iterator<Item = (&'a str, &'a str)>,
    ) {
        let Some(qb) = self.qobuz.as_ref().filter(|q| q.is_connected()) else {
            return;
        };
        let generation = qb.auth_gen();
        let ids = self.history_art.reserve(generation, rows);
        if ids.is_empty() {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = state.shutdown.cancelled() => (),
                () = state.repair_album_batch(generation, &ids) => (),
            }
            state.history_art.finish(generation, ids);
        });
    }

    async fn repair_album_batch(&self, generation: u64, ids: &[String]) {
        let _permit = self.history_art.lane.lock().await;
        let Some(qb) = &self.qobuz else { return };
        // Use the normal cached metadata read, including its exact-ID check,
        // request sharing, rate limits and public artwork registration.
        let mut covers = Vec::new();
        for id in ids {
            if qb.auth_gen() != generation || !qb.is_connected() {
                return;
            }
            if let Ok(album) = qb.get_album(id).await
                && album.artwork_url.starts_with("/media/art/qobuz/")
            {
                covers.push((id.clone(), album.artwork_url));
            }
        }
        if covers.is_empty() || qb.auth_gen() != generation {
            return;
        }
        let catalog = self.catalog.clone();
        if let Err(e) =
            tokio::task::spawn_blocking(move || catalog.repair_history_art(&covers)).await
        {
            tracing::warn!(error = %e, "history cover repair task failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn repair_budget_deduplicates_pages_and_limits_retries_per_session() {
        let repairs = Repairs::default();
        let rows = [
            ("local:1", ""),
            ("qobuz:../invalid", ""),
            ("qobuz:1", "/media/art/qobuz/known"),
            ("qobuz:2", "/media/art/remote?url=old"),
            ("qobuz:2", ""),
        ];
        let retry = || repairs.reserve(1, rows.into_iter());
        let ids = retry();
        assert_eq!(ids, ["qobuz:2"]);
        tokio::time::advance(REPAIR_WINDOW).await;
        assert!(retry().is_empty(), "slow requests stay in flight");
        repairs.finish(1, ids);
        assert!(retry().is_empty(), "back off even for missing covers");
        tokio::time::advance(REPAIR_WINDOW).await;
        assert_eq!(retry(), ["qobuz:2"]);
        let many = (0..100).map(|i| format!("qobuz:{i}")).collect::<Vec<_>>();
        let admitted = repairs.reserve(2, many.iter().map(|id| (id.as_str(), "")));
        assert_eq!(admitted.len(), MAX_REPAIRS);
        assert!(admitted.iter().any(|id| id == "qobuz:2"));
    }
}
