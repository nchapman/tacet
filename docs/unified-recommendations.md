# Unified Recommendations Architecture

`tacet` embeds the pure-Rust [`tacet-rec`](https://github.com/nchapman/tacet-recommender) recommendation engine as an on-by-default, on-server personalization and reranking layer across Similar Albums, Similar Artists, Queue → Similar, Radio, and Home Discover shelves.

## 1. Roles & Separation of Concerns

Each layer has a single, clear job:

| Component | Role | Details |
|---|---|---|
| **Local metadata fallback** (`src/radio/sources/fallback.rs`) | **Offline local candidate generator** | Generates local Radio candidates from artist / genre / era overlap so stations build without internet, Qobuz, or a loaded model. |
| **Qobuz Pattern 1** (`src/qobuz/discover.rs`) | **Remote candidate generator** | Uses Qobuz's native similarity and radio endpoints (`/album/suggest`, `/artist/getSimilarArtists`, `/radio/{track,album,artist}`, `/dynamic/suggest` fallback) to gather playable streaming candidates. |
| **`tacet-rec`** (`src/recommend/`) | **Uniform reranker & taste model** | Scores the combined local + Qobuz candidate pool uniformly in a shared 512-d MusicBrainz space (`Recording`, `ReleaseGroup`, `Artist`, `Genre`) using fixed-background z-scores and a whole-library `TasteProfile`. Runs 100% locally in milliseconds. |
| **`tacet-resolver`** (`src/resolver/`) | **Background ID enrichment** | Populates `mb_recording_id`, `mb_release_group_id`, `mb_artist_id`, `isrc`, `upc`, and genre tags so local files resolve at the highest-confidence tier in `tacet-rec`. |

Owned local copies always win when both local and Qobuz editions exist (`prefer_local_albums` / `prefer_local_tracks`, matching by UPC / ISRC before artist + title).

## 2. Candidate Gathering & Reranking Pipeline

```text
Seed (Track / Album / Artist)
  │
  ├── Local candidates: library metadata (Radio fallback; similar shelves rely on Qobuz + tacet-rec)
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
  └── Unmapped items → dampened Qobuz native rank fallback
```

### Graceful Degradation
- **Local + `tacet-rec` + Qobuz**: Combined local + streaming pool reranked by `tacet-rec` + `TasteProfile`.
- **100% Local + `tacet-rec`**: Offline Radio via the metadata fallback; similar shelves need Qobuz candidates to rerank.
- **No `tacet-rec` model loaded**: Falls back seamlessly to Qobuz native ordering with zero errors.
- **No Qobuz & no loaded model**: Similar shelves return empty cleanly; Radio still builds from the local metadata fallback.

## 3. Whole-Library `TasteProfile` & Home Discover

- `src/recommend/profile.rs` builds a multi-interest `TasteProfile` (spherical k-means clusters) from the entire unified library — local albums + synced Qobuz favorites, deduplicated to primary versions (`group_versions: true` / `is_primary = 1`).
- Cached per `(catalog_generation, model_version)` (including empty/unmapped outcomes), automatically invalidating when library ingestion, Qobuz sync, or album enrichment updates metadata.
- **Home Discover (`GET /api/v1/discover`)**: Reranks Qobuz editorial shelves in place with `rerank_albums_by_profile` at **zero extra Qobuz HTTP calls**.

## 4. Radio (`src/radio/`)

- Replaces external ListenBrainz calls with `src/radio/sources/recommender.rs`.
- Gathers local (metadata fallback) and remote (Qobuz `/radio/{track,album,artist}`, falling back to `/dynamic/suggest` only when `/radio/*` returns fewer than `limit / 2` tracks) candidates.
- Reranks the combined pool uniformly with `tacet-rec` + `TasteProfile`, preserving fetched Qobuz album metadata (`seed_album`) and candidate artist MBIDs.
- Sequences the station with `artist_graph` family spacing (`src/radio/rank.rs`) and `tacet-rec` embedding transition smoothing.

## 5. Model Bundle Lifecycle & Security (`src/recommend/bundle.rs`, `bundle_manifest.rs`)

- Supports three pre-packaged bundles from `nchapman/tacet-recommender-0.8.4` (Mini by default; larger sizes opt-in under Developer / Debug mode):
  - **Mini** (`0.8.4-mini`, ~527 MB — default)
  - **Lite** (`0.8.4-lite`, ~1.0 GB)
  - **Full** (`0.8.4-full`, ~3.2 GB)
- The default Mini bundle is baked into the Docker image at build time (`docker/model-bake.py`, a cached layer independent of app code) and loaded read-only via `TACET_REC_BAKED_DIR`, so it needs no runtime download. The model-size selector is gated behind Developer / Debug mode; larger variants download into the data volume.
- Both manifests are regenerated from one pinned commit by `scripts/gen_bundle_manifest.py` (Rust runtime manifest + `docker/model-manifest.json`).
- Downloads are pinned to an immutable Hugging Face commit (`HF_REVISION`) with a committed per-file size + SHA-256 manifest.
- Streaming downloads enforce `expected_size` before writing each chunk, verify SHA-256 before atomic rename, write a `.verified-rev` stamp, and prune inactive/older bundle directories only after the new engine loads cleanly.
- Operations are serialized and cancellable via per-operation `CancellationToken` + sequence guards so disabling the model or switching variants mid-download/load cleanly cancels stale work.
- Uses a process-wide `ort::Environment`; ONNX sessions default to `IdleUnload(10m)` (or `Ephemeral` on hosts with `< 2 GiB` RAM, overridable via `TACET_REC_ONNX_MODE`).

## 6. API & UI Surfaces

### Endpoints
- `GET /api/v1/recommendations/status` — model/download/profile status (also pushed over SSE `recommendations.status` and included in initial snapshot).
- `PUT /api/v1/recommendations/config` — enable/disable and switch bundle variant (`mini` / `lite` / `full`).
- `GET /api/v1/albums/{id}/similar?mode=...` — unified Similar Albums (`personalized`, `smart`, `qobuz`).
- `GET /api/v1/artists/similar?name=...&qobuzId=...&mode=...` — unified Similar Artists.
- `GET /api/v1/tracks/{id}/similar?mode=...` — unified Similar Tracks (Queue → Suggested).

### UI
- **Settings → Recommendations** (`RecommendationsSettingsSection.tsx`): enable toggle in the card header, the taste profile as the body (one weighted row per discovered interest), a transient activity strip (`SettingsActivityStrip.tsx`), and a debug-gated model-size selector.
- **AlbumView / ArtistsView / Queue Suggested tab**: Single consolidated Similar list per surface.
- **Settings → Developer mode**: Opt-in toggle (`web/src/lib/debugMode.ts`) gating the `<SimilarModeSelect>` (`Personalized` / `Smart` / `Qobuz`) comparison dropdown.

## 7. Future Follow-Ups
- **Home "For You" shelf**: Deep catalog discovery from `TasteProfile` once fast/cached catalog hydration is in place.
- **Vibe Search**: Natural-language prompt search UI backed by `tacet-rec`'s `encode_vibe`.
- **Listening-history weighting**: Weighting heavy-rotation albums/tracks higher in `TasteProfile` and optional library-preference boosts.
- **Qobuz ID enrichment**: Persisting Qobuz IDs during `tacet-resolver` enrichment to eliminate cold seed searches completely.
