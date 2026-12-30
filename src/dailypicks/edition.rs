//! Shared daily shelf identity. Catalog generation is a build fence, not a read key.
use chrono::{Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::time::Duration;

use crate::cache::{Namespaced, Ttl};
use crate::recommend::RecommendService;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HomeSession {
    pub(super) scope: String,
    pub(crate) authenticated: bool,
    auth_generation: u64,
    model: Option<String>,
    pub(crate) date: NaiveDate,
}

impl HomeSession {
    pub(crate) fn capture(svc: &RecommendService) -> Option<Self> {
        if !svc.enabled() {
            return None;
        }
        let (scope, authenticated, auth_generation) = match svc.qobuz.as_deref() {
            Some(q) => {
                let q = q.status();
                let mode = if q.authenticated { "qb" } else { "local" };
                (
                    format!("{mode}:{}", q.cache_epoch),
                    q.authenticated,
                    q.auth_gen,
                )
            }
            None => ("local".to_string(), false, 0),
        };
        if !authenticated && !svc.catalog.clean_local_home_inputs().unwrap_or(false) {
            return None;
        }
        let (enabled, variant, engine) = svc.home_model();
        let model = engine
            .filter(|e| !e.model_version.is_empty())
            .map(|engine| format!("{}:{}", variant.as_str(), engine.model_version));
        if !enabled {
            return None;
        }
        Some(Self {
            scope,
            authenticated,
            auth_generation,
            model,
            date: Local::now().date_naive(),
        })
    }

    pub(crate) fn ready(&self) -> bool {
        self.model.is_some()
    }

    pub(crate) fn current(&self, svc: &RecommendService) -> bool {
        Self::capture(svc).as_ref() == Some(self)
    }

    pub(crate) fn key(&self, shelf: &str) -> String {
        format!(
            "{shelf}:v3:{}:{}:{}",
            self.scope,
            self.model.as_deref().unwrap_or_default(),
            self.date
        )
    }
}

pub(super) fn digest(value: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("serializable shelf"))
    )
}

/// The pending flag is part of the initial atomic cache write. A crash before
/// acknowledgement leaves both the exact ordered selection and its timestamp.
#[derive(Serialize, Deserialize)]
pub(crate) struct Snapshot<R> {
    key: String,
    pub(super) scope: String,
    pub(crate) built_at: i64,
    next_day: i64,
    catalog_generation: u64,
    revision: String,
    pub(super) pending: bool,
    pub(crate) row: R,
}

impl<R: Serialize + DeserializeOwned> Snapshot<R> {
    pub(crate) fn new(
        session: &HomeSession,
        shelf: &str,
        generation: u64,
        row: R,
        pending: bool,
    ) -> Self {
        Self {
            key: session.key(shelf),
            scope: session.scope.clone(),
            built_at: Utc::now().timestamp(),
            next_day: super::day_start_unix(session.date.succ_opt().expect("next date")),
            catalog_generation: generation,
            revision: digest(&row),
            pending,
            row,
        }
    }

    pub(crate) fn read(ns: &Namespaced, key: &str) -> Option<Self> {
        let snapshot: Self = ns.get_json(key).ok()??;
        (snapshot.key == key
            && snapshot.built_at <= Utc::now().timestamp()
            && snapshot.built_at < snapshot.next_day
            && snapshot.revision == digest(&snapshot.row))
        .then_some(snapshot)
    }

    pub(crate) fn valid(&self, session: &HomeSession, shelf: &str) -> bool {
        session.ready()
            && self.scope == session.scope
            && self.key == session.key(shelf)
            && self.built_at >= super::day_start_unix(session.date)
            && self.built_at <= Utc::now().timestamp()
    }

    pub(crate) fn save(&self, ns: Option<&Namespaced>) {
        let Some(ns) = ns else { return };
        // Unacknowledged history matters for the whole suppression window.
        let hours = if self.pending { 30 * 24 } else { 36 };
        if ns
            .set_json(
                &self.key,
                self,
                Ttl::After(Duration::from_secs(hours * 3600)),
            )
            .is_err()
        {
            tracing::warn!("daily shelf persistence degraded");
        }
    }
}
