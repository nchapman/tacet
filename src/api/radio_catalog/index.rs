//! Immutable, release-scoped data. Only the display projection is serializable;
//! stream choices, raw provider claims and location evidence stay on the server.
use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::{ApiResult, browser, release, stations};
use crate::library::store::radio::StationIndex;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Station {
    pub id: String,
    pub name: String,
    pub country_code: String,
    pub region: String,
    pub genres: Vec<String>,
    pub languages: Vec<String>,
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    homepage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artwork_url: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    artwork_colors: Vec<String>,
}

impl Station {
    pub fn family(&self) -> &str {
        self.network_id.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Clone)]
pub(super) struct Record {
    pub station: Station,
    pub search: String,
    pub name_key: String,
    pub pin: Option<(f64, f64)>,
    pub popularity: (u64, u64),
}

pub(super) fn fold(text: &str) -> String {
    text.nfd()
        .filter(|&c| !is_combining_mark(c))
        .flat_map(char::to_lowercase)
        .collect()
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn homepage(url: Option<&str>) -> Option<String> {
    url.and_then(stations::public_http_url).map(String::from)
}

fn genres<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for genre in values.map(str::trim) {
        if let Some(first) = genre.chars().next() {
            let label = format!("{}{}", first.to_uppercase(), &genre[first.len_utf8()..]);
            if !out.contains(&label) {
                out.push(label);
            }
        }
    }
    out
}

fn languages<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for language in values
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_lowercase())
    {
        if !language.is_empty() && !out.contains(&language) {
            out.push(language);
        }
    }
    out
}

// Only use a pin when all claims with coordinates agree on it.
fn agreed<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

impl Record {
    fn new(station: Station, pin: Option<(f64, f64)>, popularity: (u64, u64)) -> Self {
        let name_key = fold(&station.name);
        let country = isocountry::CountryCode::for_alpha2(&station.country_code)
            .map(|code| code.name())
            .unwrap_or_default();
        let mut fields = vec![
            station.name.as_str(),
            station.description.as_deref().unwrap_or_default(),
            &station.country_code,
            country,
            &station.region,
        ];
        fields.extend(
            station
                .genres
                .iter()
                .chain(&station.languages)
                .map(String::as_str),
        );
        let search = fold(&fields.join(" "));
        Self {
            station,
            pin,
            popularity,
            search,
            name_key,
        }
    }

    fn catalog(row: &Value, identities: &StationIndex) -> Self {
        let id = row["id"].as_str().unwrap();
        let claims = row["radiobrowser"].as_array().unwrap();
        let pin = agreed(claims.iter().filter_map(|claim| {
            let lat = claim["geo_lat"].as_f64()?;
            let lon = claim["geo_long"].as_f64()?;
            browser::valid_coords(lat, lon).then_some((lat, lon))
        }));
        let region = agreed(claims.iter().filter_map(|c| text(&c["state"]))).unwrap_or_default();
        let aliases = stations::station_uuids(row)
            .filter(|uuid| browser::valid_uuid(uuid) && identities.owner(uuid) == Some(id))
            .map(|uuid| format!("rb-{uuid}").to_ascii_lowercase())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let station = Station {
            id: id.into(),
            name: row["name"].as_str().unwrap().into(),
            description: text(&row["description"]).map(str::to_owned),
            network_id: text(&row["network_id"]).map(str::to_owned),
            country_code: text(&row["country"])
                .filter(|s| browser::valid_country(s))
                .unwrap_or_default()
                .to_ascii_uppercase(),
            region: region.into(),
            genres: genres(row["genres"].as_array().unwrap().iter().filter_map(text)),
            languages: languages(claims.iter().filter_map(|claim| text(&claim["language"]))),
            homepage: homepage(text(&row["homepage"])),
            artwork_colors: release::artwork_colors(row),
            artwork_url: text(&row["artwork"])
                .and_then(release::artwork_name)
                .map(|name| format!("/api/v1/radio/artwork/{name}")),
            aliases,
        };
        Self::new(station, pin, (0, 0))
    }

    pub fn directory(entry: browser::Entry) -> Self {
        let station = Station {
            id: format!("rb-{}", entry.uuid),
            name: entry.name,
            country_code: entry.country_code,
            region: entry.region,
            genres: genres(entry.tags.iter().map(String::as_str)),
            languages: languages(std::iter::once(entry.language.as_str())),
            homepage: homepage(entry.homepage.as_deref()),
            description: None,
            network_id: None,
            artwork_url: None,
            artwork_colors: Vec::new(),
            aliases: Vec::new(),
        };
        Self::new(
            station,
            entry.lat.zip(entry.lon),
            (entry.votes, entry.clicks),
        )
    }

    // Keep the catalog's identity and artwork, adding only missing discovery facts.
    pub fn enrich(&mut self, other: Self) {
        self.pin = self.pin.or(other.pin);
        self.popularity = self.popularity.max(other.popularity);
        self.search.push(' ');
        self.search.push_str(&other.search);
        let station = &mut self.station;
        if station.country_code.is_empty() {
            station.country_code = other.station.country_code;
        }
        if station.region.is_empty() {
            station.region = other.station.region;
        }
        for g in other.station.genres {
            if !station.genres.contains(&g) {
                station.genres.push(g);
            }
        }
        for l in other.station.languages {
            if !station.languages.contains(&l) {
                station.languages.push(l);
            }
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Collection {
    pub id: String,
    name: String,
    description: String,
    station_count: usize,
    #[serde(skip)]
    pub members: Vec<usize>,
}

#[derive(Clone, Default, Serialize)]
pub(super) struct Filters {
    pub genres: BTreeSet<String>,
    countries: BTreeSet<String>,
    languages: BTreeSet<String>,
}

impl Filters {
    pub fn add(&mut self, station: &Station) {
        self.genres.extend(station.genres.iter().cloned());
        if !station.country_code.is_empty() {
            self.countries.insert(station.country_code.clone());
        }
        self.languages.extend(station.languages.iter().cloned());
    }
}

#[derive(Default)]
pub(super) struct Index {
    pub records: Vec<Record>,
    pub by_id: HashMap<String, usize>,
    pub identities: StationIndex,
    pub collections: Vec<Collection>,
    pub filters: Filters,
    pub popular_genres: Vec<String>,
    pub featured: Vec<usize>,
    pub playback: HashMap<String, ApiResult<stations::Station>>,
}

impl Index {
    // Called on a blocking worker once per validated release. The JSON tree is
    // discarded; queued tracks and discovery read the same immutable snapshot.
    pub fn build(catalog: Value) -> Self {
        let mut index = Self::default();
        let rows = catalog["stations"].as_array().unwrap();
        for row in rows {
            let id = row["id"].as_str().unwrap();
            index.identities.insert(id, stations::station_uuid(row));
            for uuid in stations::station_uuids(row) {
                index.identities.alias(id, uuid);
            }
        }
        let mut counts = HashMap::new();
        for (i, row) in rows.iter().enumerate() {
            let record = Record::catalog(row, &index.identities);
            let station = &record.station;
            index.by_id.insert(station.id.clone(), i);
            for alias in &station.aliases {
                index.by_id.insert(alias.clone(), i);
            }
            index.playback.insert(
                station.id.clone(),
                stations::parse_station(row, &station.id),
            );
            index.filters.add(station);
            for genre in &station.genres {
                *counts.entry(genre.clone()).or_insert(0usize) += 1;
            }
            index.records.push(record);
        }
        let mut popular: Vec<_> = index.filters.genres.iter().cloned().collect();
        popular.sort_by_key(|g| std::cmp::Reverse(counts[g]));
        popular.truncate(6);
        index.popular_genres = popular;
        let positions = |ids: &Value| -> Vec<usize> {
            let mut seen = HashSet::new();
            ids.as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| index.by_id.get(id.as_str()?).copied())
                .filter(|i| seen.insert(*i))
                .collect()
        };
        index.featured = positions(&catalog["featured"]);
        index.collections = catalog["collections"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|group| {
                let members = positions(&group["station_ids"]);
                Collection {
                    id: group["id"].as_str().unwrap().into(),
                    name: group["name"].as_str().unwrap().into(),
                    description: group["description"].as_str().unwrap().into(),
                    station_count: members.len(),
                    members,
                }
            })
            .collect();
        index
    }

    pub fn station(&self, id: &str) -> Option<&Station> {
        self.by_id.get(id).map(|&i| &self.records[i].station)
    }
}
