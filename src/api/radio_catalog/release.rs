//! Read a staged release in place. Never extract archive paths or fetch artwork URLs.
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Bytes, FetchError, MAX_CATALOG_BYTES};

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

pub(super) fn local(root: &Path) -> Result<Bytes, FetchError> {
    catalog(read(root, "catalog.json", MAX_CATALOG_BYTES)?, Some(root))
}

pub(super) fn catalog(bytes: Vec<u8>, root: Option<&Path>) -> Result<Bytes, FetchError> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err(FetchError::NotObject);
    }
    let shape: super::CatalogShape = serde_json::from_slice(&bytes)?;
    match shape.schema_version {
        3 if shape.sources.is_some() => return Ok(bytes.into()),
        3 => return Err(FetchError::Invalid),
        4 => (),
        other => return Err(FetchError::Version(other)),
    }
    let mut catalog: Value = serde_json::from_slice(&bytes)?;
    let rows = catalog["stations"].as_array().ok_or(FetchError::Invalid)?;
    let mut ids = HashSet::new();
    if rows.is_empty() || rows.len() as u64 != shape.station_count {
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
    if let Some(root) = root {
        let mut lineup: Value =
            serde_json::from_slice(&read(root, "collections.json", MAX_CATALOG_BYTES)?)?;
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
        catalog["collections"] = lineup["collections"].take();
    }
    Ok(serde_json::to_vec(&catalog)?.into())
}

fn slug(id: &str) -> bool {
    id.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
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
