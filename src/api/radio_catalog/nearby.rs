//! A nonempty local shelf always wins over a wider region or country.
use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Query, State, rejection::QueryRejection};
use axum::response::Response;
use serde::{Deserialize, Serialize};

use super::discovery::{Overlay, Page, limit, page, response};
use super::index::{Record, fold};
use super::{ApiError, ApiResult, AppState, browser};

const RADIUS_KM: u32 = 80;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::api) struct Params {
    lat: Option<f64>,
    lon: Option<f64>,
    country: Option<String>,
    region: Option<String>,
    include_directory: bool,
    offset: usize,
    limit: Option<usize>,
}

#[derive(Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Level {
    Nearby,
    Region,
    Country,
    None,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shelf<'a> {
    #[serde(flatten)]
    page: Page<'a>,
    level: Level,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_distance_km: Option<f64>,
}

impl Params {
    fn validate(&self) -> ApiResult<()> {
        let valid = match (self.lat, self.lon) {
            (None, None) => self.country.is_some(),
            (Some(lat), Some(lon)) => browser::valid_coords(lat, lon),
            _ => false,
        };
        if !valid
            || self
                .country
                .as_deref()
                .is_some_and(|s| !browser::valid_country(s))
            || self.region.as_deref().is_some_and(|s| {
                self.country.is_none()
                    || s.trim().is_empty()
                    || s.len() > 256
                    || s.contains(char::is_control)
            })
        {
            return Err(ApiError::bad_request(
                "provide valid lat and lon or a two-letter country with optional region",
            ));
        }
        Ok(())
    }

    fn shelf<'a>(
        &self,
        level: Level,
        rows: impl Iterator<Item = &'a Record>,
        limit: usize,
        unavailable: bool,
    ) -> Option<Shelf<'a>> {
        let center = self.lat.zip(self.lon);
        let region = self.region.as_deref().map(str::trim).map(fold);
        let mut ranked = Vec::new();
        for row in rows {
            let distance = center
                .zip(row.pin)
                .map_or(f64::INFINITY, |((lat, lon), (y, x))| {
                    browser::distance_km(lat, lon, y, x)
                });
            let national = self
                .country
                .as_ref()
                .is_some_and(|code| row.station.country_code.eq_ignore_ascii_case(code));
            let eligible = match level {
                Level::Nearby => distance <= f64::from(RADIUS_KM),
                Level::Region => {
                    national
                        && region
                            .as_ref()
                            .is_some_and(|r| fold(&row.station.region) == *r)
                }
                Level::Country => national,
                Level::None => false,
            };
            if eligible {
                ranked.push((distance, row));
            }
        }
        ranked.sort_by(|(a, x), (b, y)| {
            a.total_cmp(b)
                .then_with(|| y.popularity.cmp(&x.popularity))
                .then_with(|| x.station.id.cmp(&y.station.id))
        });
        let mut families = HashSet::new();
        ranked.retain(|(_, row)| families.insert(row.station.family()));
        let max = ranked.last()?.0;
        let items: Vec<_> = ranked.into_iter().map(|(_, row)| row).collect();
        Some(Shelf {
            level,
            page: page(&items, self.offset, limit, unavailable),
            max_distance_km: (level == Level::Nearby).then_some(max),
        })
    }
}

pub(in crate::api) async fn get(
    State(state): State<Arc<AppState>>,
    params: Result<Query<Params>, QueryRejection>,
) -> ApiResult<Response> {
    let Query(p) = params.map_err(|_| ApiError::bad_request("invalid nearby parameters"))?;
    p.validate()?;
    let limit = limit(p.limit)?;
    let radio = &state.radio_catalog;
    let index = radio.load().await.unwrap_or_default();
    let mut overlay = Overlay::saved(&state, &index).await?;
    for level in [Level::Nearby, Level::Region, Level::Country] {
        let live = p.include_directory && !overlay.unavailable;
        match level {
            Level::Nearby => {
                let Some((lat, lon)) = p.lat.zip(p.lon) else {
                    continue;
                };
                if live {
                    overlay.extend(&index, radio.browser.nearby(lat, lon, RADIUS_KM).await);
                }
            }
            Level::Region | Level::Country => {
                let Some(country) = &p.country else { continue };
                if level == Level::Region && p.region.is_none() {
                    continue;
                }
                let region = if level == Level::Region {
                    p.region.as_deref()
                } else {
                    None
                };
                if live {
                    overlay.extend(&index, radio.browser.region(country, region).await);
                }
            }
            Level::None => unreachable!(),
        }
        if let Some(shelf) = p.shelf(level, overlay.records(&index), limit, overlay.unavailable) {
            return Ok(response(shelf));
        }
    }
    Ok(response(Shelf {
        level: Level::None,
        page: page(&[], p.offset, limit, overlay.unavailable),
        max_distance_km: None,
    }))
}
