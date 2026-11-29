# Unified Recommendations Architecture

`tacet` embeds the pure-Rust [`tacet-rec`](https://github.com/nchapman/tacet-recommender) recommendation engine as an opt-in, on-server personalization and reranking layer across Similar Albums, Similar Artists, Queue → Similar, Radio, and Home Discover shelves.

## 1. Roles & Separation of Concerns

Each layer has a single, clear job:

| Component | Role | Details |
|---|---|---|
| **`SonicIndex`** (`src/sonic/`) | **Local candidate generator & acoustic tiebreaker** | Extracts local audio embeddings via Essentia Discogs-EffNet and generates sonically similar local albums, artists, and tracks. Also powers acoustic transition smoothing in Radio. |
| **Qobuz Pattern 1** (`src/qobuz/discover.rs`) | **Remote candidate generator** | Uses Qobuz's native similarity and radio endpoints (`/album/suggest`, `/artist/getSimilarArtists`, `/radio/{track,album,artist}`, `/dynamic/suggest` fallback) to gather playable streaming candidates. |
| **`tacet-rec`** (`src/recommend/`) | **Uniform reranker & taste model** | Scores the combined local + Qobuz candidate pool uniformly in a shared 512-d MusicBrainz space (`Recording`, `ReleaseGroup`, `Artist`, `Genre`) using fixed-background z-scores and a whole-library `TasteProfile`. Runs 100% locally in milliseconds. |
| **`tacet-resolver`** (`src/resolver/`) | **Background ID enrichment** | Populates `mb_recording_id`, `mb_release_group_id`, `mb_artist_id`, `isrc`, `upc`, and genre tags so local files resolve at the highest-confidence tier in `tacet-rec`. |

Owned local copies always win when both local and Qobuz editions exist (`prefer_local_albums` / `prefer_local_tracks`, matching by UPC / ISRC before artist + title).

## 2. Candidate Gathering & Reranking Pipeline

```text
Seed (Track / Album / Artist)
  │
  ├── Local candidates: SonicIndex (track / album / artist similarity)
  ├── Remote candidates: Qobuz Pattern 1 (/album/suggest, /artist/getSimilarArtists, /radio/*)
  │     └── Local seeds resolve Qobuz IDs once via SQLite `rec_qobuz_map` (30d hit / 7d miss;
  │         transient errors are never negative-cached)
  │
  ▼
Deduplicate & prefer owned local copies
  │
  ▼
Uniform rerank via `tacet-rec` (`score_table_rows`) + whole-library `TasteProfile` (0.25 weight)
  ├── Exact table match (`Recording` / `ReleaseGroup` / `Artist`) → fixed-background z-score
  ├── Album/track missing exact table → `Artist` table fallback with `0.82x` positive-z discount
  └── Unmapped items → dampened Sonic / Qobuz native rank fallback
```

### Graceful Degradation
- **Local + `tacet-rec` + Sonic + Qobuz**: Combined local + streaming pool reranked by `tacet-rec` + `TasteProfile`.
- **100% Local + `tacet-rec` + Sonic**: Completely offline unified similar shelves and Radio.
- **No `tacet-rec` model loaded**: Falls back seamlessly to `SonicIndex` and/or Qobuz native ordering with zero errors.
- **No Sonic & no Qobuz**: Returns empty shelves cleanly.

## 3. Whole-Library `TasteProfile` & Home Discover

- `src/recommend/profile.rs` builds a multi-interest `TasteProfile` (spherical k-means clusters) from the entire unified library — local albums + synced Qobuz favorites, deduplicated to primary versions (`group_versions: true` / `is_primary = 1`).
- Cached per `(catalog_generation, model_version)` (including empty/unmapped outcomes), automatically invalidating when library ingestion, Qobuz sync, or album enrichment updates metadata.
- **Home Discover (`GET /api/v1/discover`)**: Reranks Qobuz editorial shelves in place with `rerank_albums_by_profile` at **zero extra Qobuz HTTP calls**.

## 4. Radio (`src/radio/`)

- Replaces external ListenBrainz calls with `src/radio/sources/recommender.rs`.
- Gathers local (`SonicIndex` + local fallback) and remote (Qobuz `/radio/{track,album,artist}`, falling back to `/dynamic/suggest` only when `/radio/*` returns fewer than `limit / 2` tracks) candidates.
- Reranks the combined pool uniformly with `tacet-rec` + `TasteProfile`, preserving fetched Qobuz album metadata (`seed_album`) and candidate artist MBIDs.
- Sequences the station with `artist_graph` family spacing (`src/radio/rank.rs`) and Sonic / embedding transition smoothing.

## 5. Model Bundle Lifecycle & Security (`src/recommend/bundle.rs`, `bundle_manifest.rs`)

- Supports three opt-in pre-packaged bundles from `nchapman/tacet-recommender-v8.2`:
  - **Mini** (`v8.2-mini`, ~474 MB — default)
  - **Lite** (`v8.2-lite`, ~1.0 GB)
  - **Full** (`v8.2-full`, ~3.2 GB)
- Downloads are pinned to an immutable Hugging Face commit (`HF_REVISION`) with a committed per-file size + SHA-256 manifest.
- Streaming downloads enforce `expected_size` before writing each chunk, verify SHA-256 before atomic rename, write a `.verified-rev` stamp, and prune inactive/older bundle directories only after the new engine loads cleanly.
- Operations are serialized and cancellable via per-operation `CancellationToken` + sequence guards so disabling the model or switching variants mid-download/load cleanly cancels stale work.
- Shares one process-wide `ort::Environment` with `src/sonic/models.rs`; ONNX sessions default to `IdleUnload(10m)` (or `Ephemeral` on hosts with `< 2 GiB` RAM, overridable via `TACET_REC_ONNX_MODE`).

## 6. API & UI Surfaces

### Endpoints
- `GET /api/v1/recommendations/status` — model/download/profile status (also pushed over SSE `recommendations.status` and included in initial snapshot).
- `PUT /api/v1/recommendations/config` — enable/disable and switch bundle variant (`mini` / `lite` / `full`).
- `GET /api/v1/albums/{id}/similar?mode=...` — unified Similar Albums (`personalized`, `smart`, `sonic`, `qobuz`).
- `GET /api/v1/recommendations/similar-artists?name=...&qobuzId=...&mode=...` — unified Similar Artists.
- `GET /api/v1/recommendations/similar-tracks?trackId=...&mode=...` — unified Similar Tracks (Queue → Similar).

### UI
- **Settings → Recommendations** (`RecommendationsSettingsSection.tsx`): **Music graph model** and **Sonic analysis** with a shared transient activity strip (`SettingsActivityStrip.tsx`).
- **AlbumView / ArtistsView / QueueRelatedTab**: Single consolidated Similar list per surface (Queue tab renamed `Related` → `Similar`).
- **Settings → Developer mode**: Opt-in toggle (`web/src/lib/debugMode.ts`) gating the `<SimilarModeSelect>` (`Personalized` / `Smart` / `Sonically Similar` / `Qobuz`) comparison dropdown.

## 7. Future Follow-Ups
- **Home "For You" shelf**: Deep catalog discovery from `TasteProfile` once fast/cached catalog hydration is in place.
- **Vibe Search**: Natural-language prompt search UI backed by `tacet-rec`'s `encode_vibe`.
- **Listening-history weighting**: Weighting heavy-rotation albums/tracks higher in `TasteProfile` and optional library-preference boosts.
- **Qobuz ID enrichment**: Persisting Qobuz IDs during `tacet-resolver` enrichment to eliminate cold seed searches completely.
