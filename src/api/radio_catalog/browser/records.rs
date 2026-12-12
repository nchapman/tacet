use serde::Deserializer;
use serde::de::{SeqAccess, Visitor};
use serde_json::Value;

use super::super::stations::public_http_url;
use super::{Entry, valid_coords, valid_country, valid_uuid};

#[derive(Default)]
pub(super) struct Page {
    pub(super) count: usize,
    pub(super) entries: Vec<Entry>,
}

impl Page {
    pub(super) fn parse(bytes: &[u8], limit: usize) -> serde_json::Result<Self> {
        let mut decoder = serde_json::Deserializer::from_slice(bytes);
        let page = decoder.deserialize_seq(Rows(limit))?;
        decoder.end()?;
        Ok(page)
    }
}

// Discard malformed records individually instead of rejecting an entire region.
// Only retain one station's untrusted metadata at a time.
struct Rows(usize);

impl<'de> Visitor<'de> for Rows {
    type Value = Page;
    fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.write_str("a Radio Browser station array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Page, A::Error> {
        let mut page = Page::default();
        while let Some(row) = seq.next_element::<Value>()? {
            page.count += 1;
            if page.count <= self.0
                && let Some(entry) = entry(&row)
            {
                page.entries.push(entry);
            }
        }
        Ok(page)
    }
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect()
}

fn entry(row: &Value) -> Option<Entry> {
    let uuid = row["stationuuid"].as_str()?.trim().to_ascii_lowercase();
    let name = text(&row["name"]);
    if !valid_uuid(&uuid)
        || name.is_empty()
        || matches!(&row["lastcheckok"], Value::Bool(false))
        || row["lastcheckok"] == 0
        || row["lastcheckok"] == "0"
    {
        return None;
    }
    let mut urls: Vec<_> = ["url_resolved", "url"]
        .into_iter()
        .filter_map(|key| clean_url(&row[key]))
        .collect();
    urls.dedup();
    if urls.is_empty() {
        return None;
    }
    let mut country_code = text(&row["countrycode"]).to_ascii_uppercase();
    if !valid_country(&country_code) {
        country_code.clear();
    }
    let (lat, lon) = match (row["geo_lat"].as_f64(), row["geo_long"].as_f64()) {
        (Some(lat), Some(lon)) if valid_coords(lat, lon) => (Some(lat), Some(lon)),
        _ => (None, None),
    };
    let tags = row["tags"]
        .as_str()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64 && !s.contains(char::is_control))
        .take(16)
        .map(str::to_owned)
        .collect();
    Some(Entry {
        uuid,
        name,
        country_code,
        region: text(&row["state"]),
        language: text(&row["language"]),
        tags,
        lat,
        lon,
        homepage: clean_url(&row["homepage"]),
        urls,
        votes: row["votes"].as_u64().unwrap_or_default(),
        clicks: row["clickcount"].as_u64().unwrap_or_default(),
    })
}

fn clean_url(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    if raw.len() > 4096 {
        return None;
    }
    public_http_url(raw).map(String::from)
}
