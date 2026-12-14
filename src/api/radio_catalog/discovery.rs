//! Public discovery resources. Clients never need to understand the release schema.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State, rejection::QueryRejection};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::index::{Collection, Filters, Index, Record, Station, fold};
use super::{ApiError, ApiResult, AppState, browser, catalog_error, directory};

pub(super) fn response(body: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Home<'a> {
    station_count: usize,
    featured: Vec<&'a Station>,
    world: Vec<&'a Station>,
    collections: &'a [Collection],
    filters: &'a Filters,
    popular_genres: &'a [String],
}

fn rotate<'a>(index: &'a Index, day: usize, size: usize, skip: &[&Station]) -> Vec<&'a Station> {
    let mut networks: HashSet<_> = skip.iter().map(|s| s.family()).collect();
    let mut countries = HashSet::new();
    let count = index.records.len();
    let mut picks = Vec::new();
    for i in 0..count {
        let station = &index.records[(day * size + i) % count].station;
        if networks.contains(station.family())
            || (!station.country_code.is_empty() && !countries.insert(&station.country_code))
        {
            continue;
        }
        networks.insert(station.family());
        picks.push(station);
        if picks.len() == size {
            break;
        }
    }
    picks
}

pub(in crate::api) async fn home(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    let index = state.radio_catalog.load().await.map_err(catalog_error)?;
    let day = chrono::Utc::now().timestamp().div_euclid(86_400) as usize;
    // Small releases without picks can fit entirely on the world shelf.
    let featured = if index.featured.is_empty() && index.records.len() > 3 {
        rotate(&index, day, 3, &[])
    } else {
        index
            .featured
            .iter()
            .map(|&i| &index.records[i].station)
            .collect()
    };
    Ok(response(Home {
        station_count: index.records.len(),
        world: rotate(&index, day, 6, &featured),
        featured,
        filters: &index.filters,
        collections: &index.collections,
        popular_genres: &index.popular_genres,
    }))
}

pub(in crate::api) async fn detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let radio = &state.radio_catalog;
    let index = radio.load().await;
    if let Ok(index) = &index
        && let Some(station) = index.station(&id)
    {
        return Ok(response(station));
    }
    if let Some(uuid) = directory::uuid(&id) {
        let entry = match radio.browser.recent(uuid).await {
            Some(entry) => Some(entry),
            None => radio.directory.saved(uuid).await?,
        };
        if let Some(entry) = entry {
            return Ok(response(Record::directory(entry).station));
        }
    } else {
        index.map_err(catalog_error)?;
    }
    Err(ApiError::not_found(
        "RADIO_STATION_NOT_FOUND",
        "radio station not found",
    ))
}

// Request-local additions only. Never pollute the cached public release with
// personal snapshots, search results or the location supplied by a listener.
#[derive(Default)]
pub(super) struct Overlay {
    extra: HashMap<String, Record>,
    ranks: HashMap<String, usize>,
    pub unavailable: bool,
}

impl Overlay {
    pub async fn saved(state: &AppState, index: &Index) -> ApiResult<Self> {
        let catalog = Arc::clone(&state.catalog);
        let mut entries = tokio::task::spawn_blocking(move || {
            // An empty identity index makes this a read, never a reconciliation.
            let library = catalog.radio_library(&Default::default(), None)?;
            Ok::<_, ApiError>(
                library
                    .directory_entries
                    .into_iter()
                    .filter_map(|(id, raw)| directory::decode(&id, &raw))
                    .collect::<Vec<_>>(),
            )
        })
        .await
        .map_err(|_| ApiError::internal("STORE_ERROR", "radio library task failed"))??;
        // Multiple saved UUIDs may resolve to the same catalog station. Give
        // them a stable order independent of the store's hash iteration.
        entries.sort_unstable_by(|a, b| a.uuid.cmp(&b.uuid));
        let mut overlay = Self::default();
        for entry in entries {
            overlay.add(index, entry, None);
        }
        Ok(overlay)
    }

    pub fn extend(
        &mut self,
        index: &Index,
        result: Result<Vec<browser::Entry>, axum::http::StatusCode>,
    ) {
        match result {
            Ok(rows) => {
                for (rank, entry) in rows.into_iter().enumerate() {
                    self.add(index, entry, Some(rank));
                }
            }
            Err(_) => self.unavailable = true,
        }
    }

    fn add(&mut self, index: &Index, entry: browser::Entry, rank: Option<usize>) {
        let record = Record::directory(entry);
        let known = index
            .by_id
            .get(&record.station.id)
            .map(|&i| &index.records[i]);
        let id = &known.unwrap_or(&record).station.id;
        if let Some(rank) = rank
            && let std::collections::hash_map::Entry::Vacant(first) = self.ranks.entry(id.clone())
        {
            first.insert(rank);
            // Start fresh from the catalog on the first live hit. Otherwise a
            // stale saved alias could mask a corrected pin, region or country.
            self.extra.remove(id);
        }
        if let Some(catalog) = known {
            self.extra
                .entry(id.clone())
                .or_insert_with(|| catalog.clone())
                .enrich(record);
        } else {
            self.extra.insert(id.clone(), record);
        }
    }

    pub fn records<'a>(&'a self, index: &'a Index) -> impl Iterator<Item = &'a Record> {
        index
            .records
            .iter()
            .filter(|r| !self.extra.contains_key(&r.station.id))
            .chain(self.extra.values())
    }
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Sort {
    #[default]
    Relevance,
    Asc,
    Desc,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::api) struct Params {
    query: String,
    collection: Option<String>,
    genre: String,
    country: String,
    language: String,
    sort: Sort,
    include_directory: bool,
    offset: usize,
    limit: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page<'a> {
    stations: Vec<&'a Station>,
    total: usize,
    offset: usize,
    limit: usize,
    directory_unavailable: bool,
}

pub(super) fn limit(value: Option<usize>) -> ApiResult<usize> {
    let size = value.unwrap_or(36);
    (1..=100)
        .contains(&size)
        .then_some(size)
        .ok_or_else(|| ApiError::bad_request("limit must be between 1 and 100"))
}

pub(super) fn page<'a>(
    items: &[&'a Record],
    offset: usize,
    limit: usize,
    unavailable: bool,
) -> Page<'a> {
    Page {
        stations: items
            .iter()
            .skip(offset)
            .take(limit)
            .map(|r| &r.station)
            .collect(),
        total: items.len(),
        offset,
        limit,
        directory_unavailable: unavailable,
    }
}

#[derive(Serialize)]
struct Results<'a> {
    #[serde(flatten)]
    page: Page<'a>,
    filters: Filters,
    #[serde(skip_serializing_if = "Option::is_none")]
    collection: Option<&'a Collection>,
}

impl Params {
    fn matches(&self, station: &Station) -> bool {
        (self.country.is_empty() || station.country_code.eq_ignore_ascii_case(&self.country))
            && (self.genre.is_empty()
                || station
                    .genres
                    .iter()
                    .any(|g| g.eq_ignore_ascii_case(&self.genre)))
            && (self.language.is_empty()
                || station
                    .languages
                    .iter()
                    .any(|l| l.eq_ignore_ascii_case(&self.language)))
    }
}

pub(in crate::api) async fn list(
    State(state): State<Arc<AppState>>,
    params: Result<Query<Params>, QueryRejection>,
) -> ApiResult<Response> {
    let Query(p) =
        params.map_err(|_| ApiError::bad_request("invalid station filters or paging"))?;
    let limit = limit(p.limit)?;
    if (!p.country.is_empty() && !browser::valid_country(&p.country))
        || p.query.chars().count() > 512
    {
        return Err(ApiError::bad_request(
            "expected a two-letter country or query up to 512 characters",
        ));
    }
    let radio = &state.radio_catalog;
    let index = radio.load().await;
    let index = if p.collection.is_some() {
        index.map_err(catalog_error)?
    } else {
        index.unwrap_or_default()
    };
    let collection = p
        .collection
        .as_ref()
        .map(|id| {
            index
                .collections
                .iter()
                .find(|c| &c.id == id)
                .ok_or_else(|| {
                    ApiError::not_found("RADIO_COLLECTION_NOT_FOUND", "radio collection not found")
                })
        })
        .transpose()?;
    let query = p.query.trim();
    let mut overlay = if collection.is_some() {
        Overlay::default()
    } else {
        Overlay::saved(&state, &index).await?
    };
    if p.include_directory && collection.is_none() && (2..=120).contains(&query.chars().count()) {
        overlay.extend(&index, radio.browser.search(query).await);
    }
    let mut filters = index.filters.clone();
    for row in overlay.extra.values() {
        filters.add(&row.station);
    }
    let folded = fold(query);
    let terms: Vec<_> = folded.split_whitespace().collect();
    let mut matches: Vec<_> = match collection {
        Some(group) => group.members.iter().map(|&i| &index.records[i]).collect(),
        None => overlay.records(&index).collect(),
    };
    matches.retain(|row| {
        p.matches(&row.station)
            && (overlay.ranks.contains_key(&row.station.id)
                || terms.iter().all(|term| row.search.contains(term)))
    });
    if collection.is_none() || p.sort != Sort::Relevance {
        // No scoring on plain browse. When searching, compute the rank only
        // once per result, with a stable ID tie-break across page requests.
        matches.sort_unstable_by(|a, b| {
            a.name_key
                .cmp(&b.name_key)
                .then_with(|| a.station.id.cmp(&b.station.id))
        });
        if p.sort == Sort::Desc {
            matches.reverse();
        } else if p.sort == Sort::Relevance && !terms.is_empty() {
            matches.sort_by_cached_key(|r| {
                (
                    !index.by_id.contains_key(&r.station.id),
                    r.name_key != folded,
                    !r.name_key.starts_with(&folded),
                    !r.name_key.contains(&folded),
                    overlay
                        .ranks
                        .get(&r.station.id)
                        .copied()
                        .unwrap_or(usize::MAX),
                )
            });
        }
    }
    Ok(response(Results {
        page: page(&matches, p.offset, limit, overlay.unavailable),
        filters,
        collection,
    }))
}
