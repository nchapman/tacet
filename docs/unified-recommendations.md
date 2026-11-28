# Unified Recommendations Architecture

A simple, unified recommendation engine for `tacet` built around embedding **`tacet-rec`** (`v8.2-mini` by default) alongside our existing local **`SonicIndex`** and optional **Qobuz** catalog.

Instead of separate "Sonically Similar" and "Related / Qobuz" rows wired to disconnected backends, every discovery surface in `tacet` renders **one integrated list** powered by whatever signals are currently available—working seamlessly for a **100% local library** and unlocking deep streaming discovery when **Qobuz** is connected.

---

## 1. Guiding Philosophy: Choosing the Right Ingredients

Keeping the system simple and reliable means being deliberate about what each ingredient does—and removing what is redundant.

| Ingredient | Decision | Role in the Unified System |
| :--- | :--- | :--- |
| **`tacet-rec` (`v8.2-mini` default)** | **Embed in-process** (opt-in download; `lite`/`full` or remote HTTP later) | **Primary taste & cultural brain.** 512-d MusicBrainz space for tracks, studio LPs, artists, 878 genres, natural-language vibes, negative steering, and `artist_graph.json` hygiene. Works 100% offline in milliseconds. |
| **`SonicIndex` (local Discogs-EffNet)** | **Keep as-is** (opt-in) | **Acoustic & long-tail brain.** Covers 100% of analyzed local files (bootlegs, niche classical/jazz, demos outside `mini`), drives track-to-track transition smoothness, and differentiates tracks within an album or artist. |
| **Qobuz API** | **Keep & bridge cleanly** | **Optional streaming catalog.** Fast playable recall (`/radio/*`, `/dynamic/suggest`, `/album/suggest`, `/artist/getSimilarArtists`) plus lazy cached lookup for pure `tacet-rec` discovery. Owned local copies always win (`prefer_local_*`). |
| **`tacet-resolver`** | **Keep current ID enrichment** | Populates `mb_recording_id`, `mb_release_group_id`, `mb_artist_id`, `isrc`, `upc`, and `genres` in the background so local files resolve cleanly in `tacet-rec`. *Defer v1.1.0 liner-notes graph (credits/labels/samples/works) to its own standalone UI feature later—don't tangle it into core ranking.* |
| **`play_events_v4`** | **Keep & leverage** | Cooldowns, skip negatives, Autoplay session anchors, pure-SQL Rediscover, and multi-modal taste clustering for Home. |
| **ListenBrainz (`src/radio/sources/listenbrainz.rs`)** | **Remove** | Superseded by embedded `tacet-rec` (1000× faster, offline, private, track/album/artist/vibe-aware, no 3s external HTTP timeout). |
| **Separate Sonic vs. Related UI sections** | **Consolidate** | Replace split carousels/tabs on Album, Artist, and Queue views with single unified lists. |
| **Precomputed ACARec cache in SQLite** | **Skip** | Hierarchical `Track → Album → Artist → Genre` fallback + `SonicIndex` covers local libraries without another embedding table or background worker. Use ACARec on-the-fly *only* for an out-of-catalog seed track—always with **`audio_features: None`** (see §3.3). |

---

## 2. The Unified Model: Recall → Score → Sequence

Every recommendation feature in `tacet`—Track/Album/Artist Radio, Related Tracks, Related Albums, Similar Artists, Autoplay, Vibe Search, and Home Picks—flows through **one** 3-stage pipeline in `src/recommend/`:

```text
  Seeds (track / album / artist / session / vibe / taste cluster + negative skips)
                                      │
                                      ▼
  ┌─────────────────────────────────────────────────────────────────────────┐
  │ 1. RECALL — Collect playable candidates from what is available          │
  │    • Local library via RAM LocalRecIndex (5–15 ms for 50k tracks)       │
  │      + SonicIndex top neighbors + lightweight local metadata fallback   │
  │    • Qobuz (if connected & scope == all):                               │
  │        - Hot path: Qobuz /radio/*, /dynamic/suggest, /suggest, /similar │
  │        - Discovery path: tacet-rec catalog → local hit → lazy Qobuz     │
  └───────────────────────────────────┬─────────────────────────────────────┘
                                      │
                                      ▼
  ┌─────────────────────────────────────────────────────────────────────────┐
  │ 2. SCORE — Fixed-background z-scoring + Bayesian fusion                 │
  │    • Per-table background (μ, σ) over a fixed 512-row sample (~0.05 ms) │
  │    • Scales rec weight by conf_seed × conf_cand (protects cold seeds)   │
  │    • Symmetric consensus bonus when any 2 independent channels agree    │
  └───────────────────────────────────┬─────────────────────────────────────┘
                                      │
                                      ▼
  ┌─────────────────────────────────────────────────────────────────────────┐
  │ 3. SEQUENCE — Clean, playable, cohesive output                          │
  │    • Upgrade remote hits to owned local files (ISRC / UPC / artist+name)│
  │    • Dedupe by ID, ISRC, work_id (when known), normalized artist+title  │
  │    • Apply play_events_v4 cooldowns & skip/completion history           │
  │    • Space artists + enforce artist_graph self-alias / family caps      │
  │    • (Radio / Autoplay) Acoustic/Tier-0 transition smoothing            │
  └─────────────────────────────────────────────────────────────────────────┘
```

### Graceful Degradation (Zero Mode-Specific Spaghetti)
The exact same pipeline handles every setup automatically:
- **Local + `tacet-rec` + Sonic + Qobuz**: Cultural CF + acoustic timbre + full Qobuz catalog, preferring owned local FLACs.
- **100% Local + `tacet-rec` + Sonic**: Full cultural + acoustic similarity, Related Albums, Similar Artists, Radio, Autoplay, Vibe Search, and Home Mixes—completely offline.
- **100% Local + `tacet-rec` (no Sonic)**: Full recommendations and Vibe Search with zero audio decoding.
- **100% Local + Sonic only (no bundle downloaded)**: Falls back seamlessly to `SonicIndex` + metadata fallback.
- **Qobuz only + `tacet-rec`**: Qobuz recall reranked by `tacet-rec` + lazy discovery for Vibe and Home.
- **Offline, nothing enabled**: Local metadata fallback (same artist / composer / label / genre / era / plays) for tracks, albums, and artists.

---

## 3. How the Pieces Fit Together Cleanly

### 3.1 Hosting `tacet-rec` & Memory Discipline
Embed `Arc<RecommenderEngine>` directly in `tacet` (calling it inside `tokio::task::spawn_blocking`), downloading **`v8.2-mini`** (474 MB disk: 100k tracks, 50k studio LPs, 60k artists, 878 genres, full Vibe + ACARec) on demand into `TACET_DATA_DIR`—keeping the Docker image lean. Power users can swap to `v8.2-lite` (1.03 GB) or `v8.2-full` (3.25 GB) in Settings with zero code changes. *(Defer an optional remote `tacet-rec-server` HTTP mode to Phase 3 once the embedded engine is proven; remote mode will use ANN `recommend_*` + local intersection rather than shipping 50k local IDs over HTTP.)*

**Memory & build discipline:**
- **Disable `SearchIndex`** (`tacet` already searches `library.db` + Qobuz). At rest, `v8.2-mini` sits around **~150–200 MB incremental RSS**.
- **Guard against Vibe Search OOM spikes on 1–2 GB servers**: The 250k-vocab `tokenizer.json` (~300 MB) + ONNX Vibe sessions (~650 MB) spike RSS during a Vibe query. Enable `with_memory_pattern(false)` and OS allocator trimming (`trim_os_allocator()`) whenever Vibe sessions unload, drop the tokenizer aggressively, and auto-select `Ephemeral` (unload immediately after each query) on hosts with `< 2 GB` RAM—using `IdleUnload(120s)` only when headroom allows.
- **Prerequisites before linking `tacet-rec`**:
  1. Align `rusqlite` in `tacet/Cargo.toml` from `0.34` → `0.35` (Cargo cannot link two `bundled` `libsqlite3-sys` versions).
  2. Expose and share a single process-wide `ort::Environment` between `src/sonic/models.rs` and `tacet-rec/src/lib.rs`, matching `ort` feature flags (`tls-rustls`) cleanly across `linux/amd64` and `linux/arm64` Docker builds (with C/C++ toolchain for `usearch` + `tokenizers`).

---

### 3.2 Fast Local Scoring at Scale: `LocalRecIndex` + Hierarchical Fallback
Passing 50,000 raw string IDs to `rerank_recordings` on every click would trigger 50k–120k SQLite lookups, JSON parses, and unbounded MMR allocations (1–2s). Instead, resolve the local library **once** into a tiny RAM-resident **`LocalRecIndex`** (updated incrementally on library scan, enrichment, or bundle swap):

- Each local track/album/artist maps once to `(RecTier, table_row_idx: u32)` (~5 bytes/track ≈ 250 KB for 50k tracks).
- Maintain **deduplicated row-index arrays** (`unique_track_rows`, `unique_album_rows`, `unique_artist_rows`, `unique_genre_rows`) with inverted maps back to local IDs. A 50,000-track library collapses to ~15k unique track rows + ~4k albums + ~2k artists + ≤878 genres.
- On a query, call `tacet-rec`'s low-level `score_table_rows(table, &unique_rows, &query)` once per non-empty table: **~5–15 ms for 50,000 local tracks**, zero SQLite queries, zero JSON parsing, zero string hashing. Take only the top ~250–400 local candidates into Stage 2/3 fusion and sequencing.

| Tier | Resolution Path | Candidate Confidence (`conf_cand`) | Notes |
| :--- | :--- | :---: | :--- |
| **0: Recording** | `mb_recording_id` → alias → `isrc` (100k) | `1.00` | Exact track CF vector. |
| **1: Release Group** | `mb_release_group_id` → `upc` (50k LPs) | `0.90` | Deep cuts inherit their studio LP's era, scene, and co-listening neighborhood. |
| **2: Artist** | `mb_artist_id` → normalized artist name (60k) | `0.75` | Covers EPs, singles, and deep discographies. |
| **3: Genre** | `entity_tags` / `genre` → 878 `genre_emb` mean | `0.45` | Coarse placement so niche artists remain reachable in Vibe Search. |
| **4: Unresolved** | None | `0.00` | Handled by `SonicIndex` + local metadata fallback (including `composer` for classical). |

- **Intra-album / intra-artist tie-breaking**: When multiple local tracks share a Tier-1 album or Tier-2 artist vector, `SonicIndex` cosine naturally differentiates tracks (e.g., matching a quiet ballad to ballads rather than loud openers), with play-history affinity as secondary tie-breaker.
- **Out-of-catalog seed track**: Resolve the seed via `Recording → Release Group → on-the-fly ACARec (metadata-only) → Artist → Genre`.

---

### 3.3 Rule on ACARec + Essentia Heads
**Always pass `audio_features: None` (`has_audio = 0`) when calling `predict_cold_recording`.**

In `tacet-rec/src/acarec.rs:146-163`, passing *any* non-empty `audio_features` map sets `has_audio = 1` and imputes every absent Spotify key (`tempo`, `energy`, `valence`, `loudness`, `speechiness`, `liveness`, `key`, `mode`) to fixed pop defaults (`tempo=120`, `energy=0.5`, etc.)—which corrupts classical, ambient, and high-BPM seeds. Let ACARec use clean metadata (`genres`, title regex flags, `duration_ms`, `release_year`, artist catalog attention), and fuse `SonicIndex` directly in Stage 2.

---

### 3.4 Calibrated Scoring (Fixed-Background Z-Scoring + Symmetric Consensus)
Two traps break naive hybrid scoring across unified lists:
1. **Cross-table & pool-dependent drift**: Raw cosines across `track_emb`, `album_emb`, `artist_emb` (4-bit NF4), `genre_emb` (Float32), and `SonicIndex` (1280-d) live on different numerical scales—and normalizing by the recalled pool's own `median/MAD` saturates at 50k tracks and shifts whenever Qobuz toggles online/offline.
2. **Cold-seed hijack & asymmetric bias**: Discounting only candidate tier lets a coarse Tier-3 `"Rock"` seed for a brand-new 2026 Qobuz album overpower Qobuz `/album/suggest`, while rewarding only `rec + sonic` consensus unfairly buries unowned Qobuz discoveries.

**Simple, query-invariant fix (~30 lines of pure Rust):**
1. **Fixed 512-row background sample per table**: At bundle load, pick a deterministic 512-row sample from each `tacet-rec` table (`track_emb`, `album_emb`, `artist_emb`, plus all 878 `genre_emb`) and a 512-track reservoir from `SonicIndex`.
2. **Per-query background calibration (~0.05 ms/table)**: Dot query `q` against the 512 sample rows to get query-specific $(\mu_{q,T}, \sigma_{q,T})$ (flooring $\sigma_{q,\text{sonic}} \ge 0.08$ for tiny/homogeneous libraries). Map any raw cosine $s$ in table $T$ to $[0, 1]$:
   $$\tilde{s}_T(c) = \sigma\!\left(\frac{s - \mu_{q,T}}{a\,\sigma_{q,T}} - b\right) \qquad (\text{starting point } a = 1.5,\; b = 1.5)$$
   *(For rank-only Qobuz lists: $\tilde{s}_{\text{qobuz}}(r) = \frac{1}{1 + (r / 12)^{0.85}}$.)*
   This aligns `track`, `album`, `artist`, `genre`, and `SonicIndex` onto one invariant scale—so `album_emb`/`genre_emb` centroid inflation never hijacks Tier-0 tracks or Vibe Search.
3. **Bayesian-smoothed weighted average with `conf_seed` & symmetric consensus** ($\mu_0 = 0.40, m = 0.35$):
   $$S(c) = \frac{m \cdot \mu_0 + \sum_{k \in \text{avail}(c)} w_k(c)\,\tilde{s}_k(c)}{m + \sum_{k \in \text{avail}(c)} w_k(c)} + b_{\text{consensus}}(c)$$
   - $w_{\text{rec}}(c) = 1.00 \cdot \text{conf\_seed} \cdot \text{conf\_cand}(c)$ — where $\text{conf\_seed}$ is `1.0` (Track/Album/Artist/Vibe resolved), `0.85` (ACARec), and **`0.20`** for coarse Tier-3 Genre fallback (so Qobuz or `SonicIndex` immediately takes the wheel for brand-new 2026 Qobuz releases and niche local classical albums!).
   - $w_{\text{sonic}}(c) = 0.75$ (tracks) / $0.60$ (albums) / $0.45$ (artists) when both seed and candidate have Sonic vectors.
   - $w_{\text{qobuz}}(c) = 0.50$ when Qobuz returned the candidate.
   - **Symmetric consensus bonus**: $+0.06 \cdot \min(\tilde{s}_1, \tilde{s}_2)$ when *any* two independent channels agree (`rec + sonic` OR `rec + qobuz`, scaled by `conf_seed * conf_cand` when `rec` participates). Local preference stays honest via `prefer_local_*` + a tiny `+0.02` tie-breaker rather than a hidden Sonic monopoly.

---

### 3.5 Clean Qobuz Integration (Fast, Rate-Limit Safe)
Qobuz returns 30–60 playable items in ~250 ms, whereas resolving 50 raw MBIDs via `/catalog/search` under `Semaphore(3)` takes 4–8 seconds. Use **two clean patterns**:

1. **Pattern 1 — Hot Path (`Radio`, `Autoplay`, `Queue Related`)**:
   - Pull Qobuz `/radio/*` + `/dynamic/suggest` in parallel with `LocalRecIndex` + `SonicIndex` candidates.
   - Upgrade owned Qobuz hits to local files via `prefer_local_tracks()` (attaching their `SonicIndex` vectors!).
   - Score the combined local + Qobuz pool through `tacet-rec` (seed + negative skips + session trajectory) and fuse via §3.4.
   - **Zero extra Qobuz search calls. ~300–500 ms total latency.**

2. **Pattern 2 — Discovery Path (`Vibe Search`, `Home Picks`, `Unified Album/Artist Similar` top-up)**:
   - Retrieve top 60–80 items from `tacet-rec` (~2–15 ms). *(Skip `tacet-rec` discovery top-up when `conf_seed <= 0.25` and Qobuz/Sonic already returned strong results.)*
   - **Local library match first (0 ms)** via `isrc` / `mb_recording_id` / `upc` / `mb_release_group_id` / normalized `artist|title`.
   - **SQLite cache (`rec_qobuz_map`, 0 ms)**: `(entity_kind, canonical_key → qobuz_id | NOT_FOUND)` with 30d hit / 7d miss TTL.
   - **Bounded lazy resolution (`Semaphore(3)`)**: resolve only the **first 8–10 uncached items** eagerly (~400–800 ms) so playback or the shelf renders immediately; resolve any queue tail in the background while track #1 plays. Verify track matches by **ISRC first**, else exact normalized `artist + title` (with `album_title` tie-breaker, since `tacet-rec`'s `metadata.sqlite` does not store track duration).

**Two small data-contract cleanups in `tacet`:**
- Check live whether Qobuz `/album/suggest` includes `upc` on the wire—if so, deserialize it on `QDiscoverAlbum` (`src/qobuz/types.rs:858`) so Qobuz album candidates resolve at Tier 1 instead of dropping to Tier 2 (artist).
- Upgrade `Catalog::prefer_local_albums()` (`src/library/scanner/mod.rs:394`) to check `upc` before falling back to `(artist, title)`.

---

## 4. Clean, General Upgrades to `tacet-rec` (`../tacet-recommender`)

Four focused, general-purpose additions (~150–250 LOC total) keep all vector math inside `tacet-rec`:

1. **Row-index scoring with background stats (`score_table_rows`)**:
   - Expose `resolve_query(seeds, cold) -> Option<ResolvedQuery>` and `score_table_rows(EntityTable, &[usize], &ResolvedQuery) -> (Vec<f32>, f32, f32)` returning exact `dot_subset_multi` scores plus fixed-512-sample background `(mu, sigma)`.
   - Powers `LocalRecIndex` at 50k tracks in ~5–15 ms and automatically aligns cross-table scores.
2. **Fix `rerank_*` scalability & Entity+Mood calibration (`crates/tacet-rec/src/engine.rs:2212-2380`)**:
   - Truncate candidates to `(limit * 8).max(250)` before `get_rows` + MMR (fixing the current unbounded 50k-row allocation) and defer `metadata.get_track` until after sort/truncate when no audio filter is active.
   - Apply `score_multi_and_neg()`'s peer-scale Entity+Mood calibration inside `rerank_*` (computed over the fixed background sample so it stays stable regardless of candidate count).
   - Optionally accept `(norm_artist, norm_album)` fallback in `resolve_album_id` if Qobuz `/album/suggest` omits `upc`.
3. **Granular `LoadOptions` & shared `ort::Environment`**:
   - Split `low_memory` into `build_search_index: bool`, `sqlite_mmap_bytes: u64`, and `onnx_lifecycle: Warm | Ephemeral | IdleUnload(Duration)` (with `with_memory_pattern(false)` + `trim_os_allocator()` on unload).
   - Make `shared_ort_env()` / optional external `ort::Environment` public so `tacet` and `tacet-rec` share one ONNX runtime cleanly.
4. **Public read-only vector & graph accessors**:
   - Expose `album_embedding(idx)`, `artist_embedding(idx)` (matching existing `track_embedding`), and `artist_graph_related(artist_mbid)` for 512-d Home clustering, Tier-0 transition smoothing, and artist-family hygiene.

---

## 5. Every App Surface (Before → After)

| Surface | Before | After (One Unified Experience) |
| :--- | :--- | :--- |
| **Album Page** (`AlbumView.tsx`) | Separate *Sonically Similar Albums* + Qobuz-only *Related Albums* | **One "Related Albums" shelf** (`GET /api/v1/albums/{id}/similar`): fuses `LocalRecIndex` + `SonicIndex` album centroids + local metadata fallback (genre/era/composer/label) + (if connected) Qobuz `/album/suggest` & Pattern 2 discovery. Owned albums show the *In Library* badge right beside Qobuz discoveries. Works 100% locally. |
| **Artist Page** (`ArtistsView.tsx`) | Separate *Sonically Similar Artists* + Qobuz-ID-only *Similar Artists* | **One "Similar Artists" shelf** (`GET /api/v1/artists/similar?name=...&qobuzId=...`): fuses `LocalRecIndex` + `SonicIndex` artist centroids + local metadata fallback + (if connected) Qobuz & Pattern 2 discovery, enforcing `artist_graph` self-alias/side-project hygiene. Works 100% locally. |
| **Queue Panel** (`QueueRelatedTab.tsx`) | Separate *Sonically Similar* (5) + *Related Tracks* (20) | **One "Related Tracks" list** driven by **session trajectory** (last 4 tracks weighted `[1.0, 0.7, 0.5, 0.35]` + in-session skips as negatives), fusing `tacet-rec` + `SonicIndex` + Qobuz Pattern 1. |
| **Radio** (`src/radio/` → `src/recommend/`) | 4-source `max(score)` blend with external ListenBrainz | Unified pipeline with calibrated fusion, user skip negatives (`skips >= 2` without letting global taste hijack an explicit seed), opportunistic `work_id` dedup (from Tier-0 metadata), artist-graph caps, and **transition smoothing** (`0.80 * rel + 0.20 * trans`, using `SonicIndex` cosine when analyzed, else Tier-0 `tacet-rec` cosine, and **never** boosting same-artist pairs so Tier-1/2 fallback doesn't self-cluster). |
| **Continue Playing (Autoplay)** *(New)* | Planned, unimplemented | Per-zone toggle; tops up 5–10 tracks when `<= 2` remain. Seeds from a **session anchor** (`0.30` weight on the last 1–2 manual plays so multi-hour sessions never drift) + last 5–6 plays (`0.70` weight) + in-session negative skips. **Album-outro safeguard**: if the user played `>= 4` consecutive tracks from one album, seed from the Release Group (or Artist + Qobuz `/radio/album` / local Sonic centroid if the album is cold) + last-3 centroid. |
| **Vibe Search & Vibe Radio** *(New)* | Not available | Natural-language prompt (*"late night rainy Tokyo jazz"*) via `encode_vibe` over **100% local library** (`LocalRecIndex` + decade alignment from `track.year` + light Essentia acoustic-cue boost for *instrumental/acoustic/relaxed/aggressive*) AND **Qobuz** (Pattern 2 lazy resolution). |
| **Home View** (`HomeView.tsx`) *(New)* | Heavy Rotation + Recently Added + Qobuz editorial shelves | Add three lightweight shelves: **(1) Mixes For You** & **(2) Picked For You Albums** via multi-modal taste clustering over `play_events_v4` (only `Completed` or `Partial >= 45s`, 21d half-life, `Manual/Album = 1.0`, `Radio/Autoplay = 0.55`, `Shuffle = 0.35`; gated on `>= 15` unique resolved plays; $K = \text{clamp}(\text{artists}/6, 1, 4)$ spherical clusters named via top `genre_emb` + anchor artists; cached in SQLite for `< 20 ms` load), plus **(3) Rediscover** via pure SQL (high-completion albums/tracks unplayed for `> 45d`). |

---

## 6. Phased Rollout

### Phase 1 — Core Unified Engine & Consolidating Existing Surfaces
1. Land the 4 general-purpose upgrades in `../tacet-recommender` (`tacet-rec`).
2. Align `rusqlite 0.35`, share `ort::Environment`, add UPC check to `prefer_local_albums()`, and check `upc` on Qobuz `/album/suggest`.
3. Add `src/recommend/` with opt-in `v8.2-mini` bundle download, RAM `LocalRecIndex`, fixed-background z-scoring + Bayesian fusion, and local metadata fallback for albums & artists.
4. Remove `src/radio/sources/listenbrainz.rs` and upgrade Radio to the unified engine (local + Qobuz Pattern 1).
5. Consolidate **Related Albums**, **Similar Artists**, and **Related Tracks** into single unified endpoints and UI lists (retiring the split Sonic vs. Related UI sections).

### Phase 2 — Autoplay & Lazy Qobuz Discovery Bridge
1. Add persistent `rec_qobuz_map` SQLite cache + bounded lazy Qobuz resolver (Pattern 2: local-first → cache → eager top-8 + background tail).
2. Upgrade Queue Related Tracks to multi-track session trajectory + in-session skips.
3. Ship **Continue Playing (Autoplay)** with session anchor, album-outro safeguard, and acoustic transition smoothing.

### Phase 3 — Vibe Search, Personalized Home & Power-User Controls
1. Ship **Natural-Language Vibe Search & Vibe Radio** (local + Qobuz) with cgroup/RAM-aware ONNX lifecycle (`Ephemeral` on `< 2 GB`, `IdleUnload` otherwise).
2. Ship **Personalized Home** (Mixes For You, Picked For You Albums, pure-SQL Rediscover).
3. Add Settings controls for bundle tier (`mini` / `lite` / `full`) and optional remote `tacet-rec-server` URL.

---

## 7. Pre-Ship Validation Checklist

1. **Cross-table calibration check on `v8.2-mini`**: Sample 200 queries across track/album/artist/vibe seeds and verify fixed-512-sample z-scoring aligns `track_emb`, `album_emb`, `artist_emb`, and `genre_emb` cleanly.
2. **50k-track latency & 1 GB container RSS benchmark**: Measure `LocalRecIndex` + `score_table_rows` latency (target `< 15 ms`) and peak Vibe Search RSS inside `debian:trixie-slim` with `Ephemeral` vs `IdleUnload`.
3. **Live Qobuz `/album/suggest` payload check**: Verify whether `upc` is returned on the wire.
4. **4-slice offline replay on real `library.db` + `play_events_v4`** (tune `a, b, w_*, m` empirically):
   - Local + Qobuz + Sonic (verify healthy owned-vs-discovery balance on unified lists)
   - 100% local + Sonic (verify Tier-0 canon doesn't starve local deep cuts)
   - Cold 2025/2026 Qobuz release (verify `conf_seed` lets Qobuz take the wheel)
   - 100% local niche/classical album with Sonic on vs. off
