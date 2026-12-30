use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use rusqlite::{Connection, OptionalExtension, params};
use url::Url;

use super::download::{MAX_BYTES, Validators, trusted};
use super::{DAY, MAX_AGE, digest};
use crate::media::art::{DEFAULT_RAM_BYTES, HotCache};

pub(super) struct Mapping {
    pub url: Url,
    pub content: Option<String>,
    pub validated: i64,
    pub validators: Validators,
    pub missing_until: i64,
}

pub(super) struct Limits {
    pub disk: u64,
    pub ram: u64,
    pub mappings: u64,
}

impl Default for Limits {
    fn default() -> Self {
        fn setting(key: &str, default: u64) -> u64 {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        }
        Self {
            disk: setting("TACET_ART_CACHE_BYTES", 2 << 30),
            ram: setting("TACET_ART_RAM_BYTES", DEFAULT_RAM_BYTES),
            mappings: setting("TACET_ART_MAX_MAPPINGS", 250_000),
        }
    }
}

pub(in crate::media) struct Store {
    // Separate WAL connections: synchronous projection never takes the file
    // lock or waits for a download/codec, only short index statements.
    index: Mutex<Connection>,
    files: Mutex<Files>,
    quota: u64,
    degraded: AtomicBool,
    saturated: AtomicBool,
}

type Error = Box<dyn std::error::Error + Send + Sync>;

pub(super) fn source_id(url: &Url) -> String {
    digest(format!("qobuz-public-art-v1:{url}").as_bytes())
}

impl Store {
    pub(super) fn open(dir: &Path, limits: Limits, now: i64) -> Result<Self, Error> {
        for path in [dir.to_owned(), dir.join("originals"), dir.join("variants")] {
            fs::create_dir_all(&path)?;
            if !path.symlink_metadata()?.is_dir() {
                return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
            }
        }
        let path = dir.join("index.db");
        let db = Connection::open(&path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS sources (
                id TEXT PRIMARY KEY, url TEXT NOT NULL, touched INTEGER NOT NULL,
                content TEXT, validated INTEGER NOT NULL DEFAULT 0, etag TEXT, modified TEXT,
                missing_until INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS source_content ON sources(content);
            CREATE INDEX IF NOT EXISTS source_touched ON sources(touched);
            CREATE TABLE IF NOT EXISTS files (
                name TEXT PRIMARY KEY, content TEXT, sha TEXT NOT NULL, size INTEGER NOT NULL,
                variant INTEGER NOT NULL, accessed INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS file_lru ON files(variant DESC,accessed);
            CREATE INDEX IF NOT EXISTS file_content ON files(content);",
        )?;
        db.execute("DELETE FROM sources WHERE touched<=?", [now - MAX_AGE])?;
        let files = Files::open(dir, Connection::open(path)?, &limits)?;
        Ok(Self {
            index: Mutex::new(db),
            files: Mutex::new(files),
            quota: limits.mappings,
            degraded: AtomicBool::new(false),
            saturated: AtomicBool::new(false),
        })
    }

    fn checked<T, E>(&self, result: Result<T, E>) -> Option<T> {
        if result.is_err() {
            self.degraded.store(true, Ordering::Relaxed);
        }
        result.ok()
    }

    pub(super) fn register(&self, url: &str, now: i64) -> Option<String> {
        let url = Url::parse(url).ok().filter(trusted)?;
        let id = source_id(&url);
        let db = self.index.lock().ok()?;
        let revision = self.checked(
            db.query_row(
                "SELECT content,touched FROM sources WHERE id=? AND url=?",
                params![id, url.as_str()],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional(),
        )?;
        let mut path = format!("/media/art/qobuz/{id}");
        if let Some((content, touched)) = revision {
            if now.saturating_sub(touched) >= DAY {
                self.checked(
                    db.execute("UPDATE sources SET touched=? WHERE id=?", params![now, id]),
                )?;
            }
            if let Some(hash) = content.filter(|s| valid_hash(s)) {
                path.push_str(&format!("?v={hash}"));
            }
        } else {
            self.checked(db.execute("DELETE FROM sources WHERE touched<=?", [now - MAX_AGE]))?;
            let added=self.checked(db.execute(
                "INSERT INTO sources(id,url,touched) SELECT ?,?,? WHERE (SELECT count(*) FROM sources)<?",
                params![id,url.as_str(),now,self.quota],
            ))?;
            self.saturated.store(added == 0, Ordering::Relaxed);
            if added == 0 {
                return None;
            }
        }
        Some(path)
    }

    pub(super) fn mapping(&self, id: &str, now: i64) -> Option<Mapping> {
        let db = self.index.lock().ok()?;
        let (raw,content,validated,etag,modified,missing_until,touched)=self.checked(
            db.query_row(
                "SELECT url,content,validated,etag,modified,missing_until,touched FROM sources WHERE id=?",
                [id],
                |r| Ok((
                    r.get::<_,String>(0)?, r.get::<_,Option<String>>(1)?,
                    r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get::<_,i64>(6)?,
                )),
            ).optional(),
        )??;
        let url = Url::parse(&raw).ok().filter(trusted)?;
        if source_id(&url) != id {
            return None;
        }
        if now.saturating_sub(touched) >= DAY {
            self.checked(db.execute("UPDATE sources SET touched=? WHERE id=?", params![now, id]));
        }
        Some(Mapping {
            url,
            content: content.filter(|s| valid_hash(s)),
            validated,
            validators: Validators { etag, modified },
            missing_until,
        })
    }

    pub(super) fn publish(
        &self,
        id: &str,
        old: Option<&str>,
        content: Option<&str>,
        time: i64,
        validators: Validators,
        missing_until: i64,
    ) {
        let db = self.index.lock().unwrap_or_else(|e| e.into_inner());
        self.checked(db.execute(
            "UPDATE sources SET content=?,validated=?,etag=?,modified=?,missing_until=? WHERE id=?",
            params![
                content,
                time,
                validators.etag,
                validators.modified,
                missing_until,
                id
            ],
        ));
        drop(db);
        if let Some(old) = old.filter(|h| Some(*h) != content) {
            let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
            self.checked(files.collect(old));
        }
    }

    pub fn read(&self, name: &str) -> Option<Bytes> {
        self.checked(self.files.lock().ok()?.read(name))?
    }

    pub fn write(&self, name: &str, content: Option<&str>, data: Bytes) -> bool {
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        self.checked(files.write(name, content, data))
            .unwrap_or(false)
    }

    pub(super) fn stats(&self) -> serde_json::Value {
        let files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "persistent": !self.degraded.load(Ordering::Relaxed),
            "mappingQuotaReached": self.saturated.load(Ordering::Relaxed),
            "diskBytes":files.used, "ramBytes":files.hot.used, "evictions":files.evictions,
            "diskLimit":files.disk, "ramLimit":files.hot.limit, "mappingLimit":self.quota,
        })
    }
}

pub(super) fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

struct Files {
    dir: PathBuf,
    db: Connection,
    used: u64,
    disk: u64,
    hot: HotCache,
    tick: u64,
    evictions: u64,
}

impl Files {
    fn open(dir: &Path, db: Connection, limits: &Limits) -> Result<Self, Error> {
        db.execute_batch("PRAGMA synchronous=NORMAL;
            DELETE FROM files WHERE content IS NOT NULL AND NOT EXISTS (SELECT 1 FROM sources WHERE sources.content=files.content);")?;
        // Only touch our two private directories and exact old cache names.
        for folder in ["originals", "variants"] {
            for entry in fs::read_dir(dir.join(folder))? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !entry.file_type()?.is_dir()
                    && !db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM files WHERE name=? AND variant=?)",
                        params![name, folder == "variants"],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    fs::remove_file(entry.path())?;
                }
            }
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((hash, suffix)) = name.split_once('_')
                && crate::media::is_art_hash(hash)
                && matches!(suffix, "400.jpg" | "400.webp" | "1000.jpg" | "1000.webp")
            {
                fs::remove_file(entry.path())?;
            }
        }
        let (used, tick) = db.query_row(
            "SELECT coalesce(sum(size),0),coalesce(max(accessed),0) FROM files",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut files = Self {
            dir: dir.into(),
            db,
            used,
            disk: limits.disk,
            hot: HotCache::new(limits.ram),
            tick,
            evictions: 0,
        };
        files.reserve(0, false)?;
        Ok(files)
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        if name.is_empty()
            || name.starts_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(self
            .dir
            .join(if valid_hash(name) {
                "originals"
            } else {
                "variants"
            })
            .join(name))
    }

    fn remove(&mut self, name: &str) -> Result<(), Error> {
        match fs::remove_file(self.path(name)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
        if let Some(size) = self
            .db
            .query_row(
                "DELETE FROM files WHERE name=? RETURNING size",
                [name],
                |r| r.get::<_, u64>(0),
            )
            .optional()?
        {
            self.used = self.used.saturating_sub(size);
        }
        self.hot.remove(name);
        Ok(())
    }

    fn collect(&mut self, hash: &str) -> Result<(), Error> {
        let names=self.db.prepare(
            "SELECT name FROM files WHERE content=?1 AND NOT EXISTS(SELECT 1 FROM sources WHERE content=?1)",
        )?.query_map([hash],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
        for name in names {
            self.remove(&name)?;
        }
        Ok(())
    }

    fn reserve(&mut self, size: u64, variant: bool) -> Result<bool, Error> {
        if size > self.disk {
            return Ok(false);
        }
        while self.used > self.disk - size {
            let Some(name)=self.db.query_row(
                "SELECT name FROM files WHERE variant>=? ORDER BY variant DESC,accessed LIMIT 1",
                [variant], |r|r.get::<_,String>(0),
            ).optional()? else{return Ok(false)};
            self.remove(&name)?;
            self.evictions += 1;
        }
        Ok(true)
    }

    fn read(&mut self, name: &str) -> Result<Option<Bytes>, Error> {
        self.tick += 1;
        let Some((sha, size)) = self
            .db
            .query_row(
                "UPDATE files SET accessed=? WHERE name=? RETURNING sha,size",
                params![self.tick, name],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        if let Some(data) = self.hot.get(name) {
            return Ok(Some(data));
        }
        let path = self.path(name)?;
        if size <= MAX_BYTES as u64
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == size)
            && let Ok(raw) = fs::read(path)
            && digest(&raw) == sha
            && (!valid_hash(name) || name == sha)
        {
            let data = Bytes::from(raw);
            self.hot.put(name, data.clone());
            return Ok(Some(data));
        }
        self.remove(name)?;
        Ok(None)
    }

    // All reads are owned Bytes. One writer reserves space (including its
    // temp file) under this lock before writing, then publishes the index.
    fn write(&mut self, name: &str, content: Option<&str>, data: Bytes) -> Result<bool, Error> {
        if self.read(name)?.is_some() {
            return Ok(true);
        }
        let variant = !valid_hash(name);
        let size = data.len() as u64;
        if !self.reserve(size, variant)? {
            return Ok(false);
        }
        let path = self.path(name)?;
        let tmp = path.with_extension(format!("{:016x}.tmp", rand::random::<u64>()));
        let mut file = fs::File::create_new(&tmp)?;
        if let Err(error) = file.write_all(&data).and_then(|()| fs::rename(&tmp, &path)) {
            let _ = fs::remove_file(tmp);
            return Err(error.into());
        }
        if let Err(error) = self.db.execute(
            "INSERT INTO files VALUES (?,?,?,?,?,?)",
            params![name, content, digest(&data), size, variant, self.tick],
        ) {
            let _ = fs::remove_file(path);
            return Err(error.into());
        }
        self.used += size;
        self.hot.put(name, data);
        Ok(true)
    }
}
