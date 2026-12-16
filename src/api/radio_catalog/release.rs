//! Validate hosted and embedded metadata or read a staged release in place.
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{FetchError, MAX_CATALOG_BYTES};

fn bounded(reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("oversized release entry"));
    }
    Ok(bytes)
}

fn read(root: &Path, name: &str, limit: usize) -> io::Result<Vec<u8>> {
    if root.is_dir() {
        let path = root.join(name);
        if path.is_symlink() || path.parent().is_some_and(Path::is_symlink) || !path.is_file() {
            return Err(io::Error::other("expected regular release file"));
        }
        return bounded(File::open(path)?, limit);
    }
    let file = File::open(root)?;
    if file.metadata()?.len() > 512 * 1024 * 1024 {
        return Err(io::Error::other("oversized radio bundle"));
    }
    let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
    let entry = archive.by_name(name)?;
    if entry.compression() != zip::CompressionMethod::Stored || !entry.is_file() {
        return Err(io::Error::other("expected stored release file"));
    }
    bounded(entry, limit)
}

pub(super) fn baked() -> Result<Value, FetchError> {
    use flate2::read::GzDecoder;
    let unpack = |bytes: &[u8]| bounded(GzDecoder::new(bytes), MAX_CATALOG_BYTES);
    let catalog = unpack(include_bytes!("baked/catalog.json.gz"))?;
    let collections = unpack(include_bytes!("baked/collections.json.gz"))?;
    hosted(&catalog, Ok(&collections), true)
}

pub(super) fn local(root: &Path) -> Result<Value, FetchError> {
    let mut catalog: Value =
        serde_json::from_slice(&read(root, "catalog.json", MAX_CATALOG_BYTES)?)?;
    let ids = validate(&catalog)?;
    catalog["collections"] =
        parse_collections(&ids, &read(root, "collections.json", MAX_CATALOG_BYTES)?)?;
    Ok(catalog)
}

pub(super) fn hosted(
    bytes: &[u8],
    collections: Result<&[u8], FetchError>,
    require_complete: bool,
) -> Result<Value, FetchError> {
    let mut catalog: Value = serde_json::from_slice(bytes)?;
    let ids = validate(&catalog)?;
    // Never replace a working release with a partial update. With no other
    // source at all the station catalog can still be used by itself.
    catalog["collections"] = match collections.and_then(|bytes| parse_collections(&ids, bytes)) {
        Ok(groups) => groups,
        Err(error) if require_complete => return Err(error),
        Err(error) => {
            tracing::warn!(%error, "radio collections unavailable");
            Value::Array(Vec::new())
        }
    };
    // Only the local bundle contains the PNGs. Don't advertise broken artwork URLs.
    for row in catalog["stations"]
        .as_array_mut()
        .ok_or(FetchError::Invalid)?
    {
        row["artwork"] = Value::Null;
    }
    Ok(catalog)
}

fn validate(catalog: &Value) -> Result<HashSet<&str>, FetchError> {
    if !catalog.is_object() {
        return Err(FetchError::NotObject);
    }
    let version = catalog["schema_version"]
        .as_u64()
        .ok_or(FetchError::Invalid)?;
    if version != 4 {
        return Err(FetchError::Version(version));
    }
    let rows = catalog["stations"].as_array().ok_or(FetchError::Invalid)?;
    let mut ids = HashSet::new();
    if !catalog["generated_at"].is_string()
        || rows.is_empty()
        || catalog["station_count"].as_u64() != Some(rows.len() as u64)
    {
        return Err(FetchError::Invalid);
    }
    for row in rows {
        let id = row["id"].as_str().ok_or(FetchError::Invalid)?;
        if !slug(id)
            || id.starts_with("rb-")
            || !ids.insert(id)
            || !row["name"].is_string()
            || !row["streams"].as_array().is_some_and(|streams| {
                !streams.is_empty() && streams.iter().all(|stream| stream["url"].is_string())
            })
            || !row["radiobrowser"].as_array().is_some_and(|claims| {
                claims.iter().all(|claim| {
                    claim["stationuuid"]
                        .as_str()
                        .is_some_and(|uuid| !uuid.trim().is_empty())
                })
            })
            || !row["genres"]
                .as_array()
                .is_some_and(|genres| genres.iter().all(Value::is_string))
        {
            return Err(FetchError::Invalid);
        }
    }
    Ok(ids)
}

fn parse_collections(ids: &HashSet<&str>, bytes: &[u8]) -> Result<Value, FetchError> {
    let mut lineup: Value = serde_json::from_slice(bytes)?;
    if lineup["schema_version"] != 1 {
        return Err(FetchError::Invalid);
    }
    let mut seen = HashSet::new();
    for group in lineup["collections"]
        .as_array()
        .ok_or(FetchError::Invalid)?
    {
        let id = group["id"].as_str().ok_or(FetchError::Invalid)?;
        let members = group["station_ids"].as_array().ok_or(FetchError::Invalid)?;
        let mut unique = HashSet::new();
        if !slug(id)
            || !seen.insert(id)
            || !group["name"].is_string()
            || !group["description"].is_string()
            || members.is_empty()
            || !members.iter().all(|m| {
                m.as_str()
                    .is_some_and(|s| ids.contains(s) && unique.insert(s))
            })
        {
            return Err(FetchError::Invalid);
        }
    }
    Ok(lineup["collections"].take())
}

fn slug(id: &str) -> bool {
    id.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

// The hosted JSON includes the logo swatches even when the PNG isn't staged.
// Keep only literal sRGB values, in coverage order, never arbitrary CSS.
pub(super) fn artwork_colors(row: &Value) -> Vec<String> {
    let mut colors = Vec::new();
    for color in row["artwork_colors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if let Some(hex) = color.strip_prefix('#')
            && hex.len() == 6
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let color = color.to_ascii_uppercase();
            if !colors.contains(&color) {
                colors.push(color);
                if colors.len() == 3 {
                    break;
                }
            }
        }
    }
    colors
}

pub(super) fn artwork_name(path: &str) -> Option<&str> {
    let name = path.strip_prefix("artwork/")?;
    let hash = name.strip_suffix(".png")?;
    (hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    .then_some(name)
}

pub(super) fn artwork(root: &Path, name: &str) -> Option<Vec<u8>> {
    let path = format!("artwork/{name}");
    artwork_name(&path)?;
    let data = read(root, &path, 2 * 1024 * 1024).ok()?;
    (data.starts_with(b"\x89PNG\r\n\x1a\n") && name == format!("{:x}.png", Sha256::digest(&data)))
        .then_some(data)
}
