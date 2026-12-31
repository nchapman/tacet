# Server-owned Qobuz caching in API v2

**Status: API v2, contract revision 2.** Upgrade the [server and clients together](api-client-parity.md). The design and acceptance targets below use `tacet` `34e257f` and `tacet-mobile` `9a41da2` as the pre-change baseline. These budgets are defaults, not measurements of live traffic.

## Operating this revision

- Restart with the same data directory to retain server identity, verified account scope, metadata and public artwork. On a new server or account, let the caches fill on demand. The older unscoped entries are not a fallback. Back up the stopped data directory before upgrading or rolling back.
- Read `GET /api/v2/diagnostics/cache` directly on loopback, not through a forwarding proxy. Compare `qobuz.operations` demand, flight joins, attempts and bytes with `artwork` downloads, encodes, evictions and byte usage. The KV budget is shared with other metadata. An in-memory fallback loses warm reuse on restart.
- Set `TACET_ART_CACHE_BYTES` (default 2147483648), `TACET_ART_RAM_BYTES` (67108864) and `TACET_ART_MAX_MAPPINGS` (250000) before startup. These limits do not change the audio transcode budget.
- Only trusted provider conversions register public artwork. The current index uses one selected unsigned HTTPS source per ID, not a candidate ladder. The metadata KV keeps a vetted descriptor for lazy index repair. Library and queue rows keep stable relative IDs. Unverified legacy URLs and private covers become placeholders. Recently Played and history reads queue background repairs by Qobuz album ID (one metadata request at a time, up to 24 distinct albums per five minutes per session). Verified public covers replace legacy snapshot URLs and trigger `history.updated` without adding favorites. No image bytes are fetched during repair. Mappings age by access rather than a full library reference scan. Stale originals are conditionally revalidated on demand.
- On startup, a connected account with no recorded favorites sync or a failed last attempt syncs in the background. This includes upgrades that reset an unverified mirror and servers already upgraded to v0.20.0 without syncing. No button press is required. Recovery retries failed favorites syncs with backoff, attempts playlist refresh as on login, and skips healthy restarts even when the collection is empty. Wait for a successful sync before removing saved albums.
- Overlapping Qobuz library refreshes (startup recovery, login, `provider=all` and `provider=qobuz`) share the current favorites and playlist pass. No sync result is cached. Changing sessions or editing favorites separates subsequent requests. An older snapshot that races a favorites edit is discarded; a waiting caller can retry `409 SYNC_SUPERSEDED`. The playlist screen's five-minute throttle is separate.
- A public artwork CDN 401 or 403 retires that source's cached revision and validators. Tacet returns 404 without retrying the source for five minutes, including across restarts with an intact index. A changed source is eligible immediately. Missing images retain the one-hour retry interval.
- Radio shares Qobuz candidate reads, not finished stations. `qobuz.operations.radio` counts dedicated GETs. `qobuz.operations.dynamic` counts read-only `POST /dynamic/suggest` calls for radio and playlist continuation. Identical requests within one account share a flight and a five-minute result, with no stale window. The key hashes the ordered seeds, listening exclusions and limit. Changes to these inputs cause a new read; ranking, feedback and playback remain live.
- The design below also records longer-term targets. Broader prewarming and shared palette generation remain deferred. A playlist revision protects the ordered selection, not a transaction on the provider. Mock-provider and fake-CDN tests exercise sharing and restart; no live latency or byte-savings estimates are implied.

**Goal:** four clients browsing one Tacet server should generate no more upstream work than one client for the same cacheable data. With cold caches, four concurrent album views should cost one album fetch. Four requests for its cover, even at different sizes, should cost one source download. Restarting Tacet with a healthy, fresh disk cache should cost zero additional fetches.

The unit of reuse is a **provider read**, not an entire Tacet response. One screen can need several different reads. Different accounts, pages, expired entries, eviction, explicit syncs, retries and genuinely different recommendation inputs can all require new requests.

## Ownership

| Layer | Owns | Does not own |
|---|---|---|
| Web, desktop, Flutter | Immediate display, decoded images, scroll position, request cancellation, debounce, intent prefetch and short-lived response reuse | Qobuz credentials, CDN selection, upstream page sizes, provider TTLs or refresh scheduling |
| Tacet API and library | Membership, independent favorites, versions, availability, history, visibility, ranking, queue decisions and synchronized playlists | Long-lived copies of fully assembled API responses |
| Qobuz client | Shared metadata, request coalescing, validation, refresh, rate limits, authentication boundaries | UI layout or library truth |
| Artwork service | Validated originals, rendered variants, HTTP validators, disk and RAM budgets | Audio, account authorization or client styling |
| Media service | Short-lived stream URLs and existing [transcode cache](../src/media/transcode_cache.rs) | Persistent copies of signed URLs or a new offline audio library |

Keep these stores separate. In particular, scrolling through album covers must not evict catalog metadata from SQLite. No new daemon, Redis dependency or cross-server coordination.

## Baseline: where requests duplicated

[Startup](../src/main.rs) opens `cache/cache.db` under the data directory, falling back to memory. The [SQLite KV](../src/cache/mod.rs) has namespaces, TTLs, eviction by access time, a shared 256 MiB value budget and aggregate hit/miss counters. The [Qobuz client](../src/qobuz/client/mod.rs) uses `qobuz:` and [singleflight](../src/singleflight.rs) for selected reads. Expired entries are deleted on read. The in-flight operation currently ends **before** validation and KV publication; each waiter can write the result again.

| Before revision 2 | Consequence |
|---|---|
| [Catalog](../src/qobuz/client/catalog.rs) album, track and artist JSON lasts 7 days; catalog and public playlist search last 1 hour. | Identical requests generally share results. The [album handler](../src/api/handlers_library.rs) correctly overlays current library data after lookup. |
| [Web/desktop](../web/src/lib/prefetch.ts) request 50 additional artist albums, expanded to 200 candidates on the server. Flutter requests 40 unfiltered. [Prewarming](../src/qobuz/client/favorites.rs) requests 50. | Three different `/artist/get` keys for one artist. Conversely, [unified search](../src/api/handlers_search.rs) already uses fixed upstream windows before filtering. |
| [Public playlist detail](../src/api/handlers_playlists.rs) fetches metadata and [track pages](../src/qobuz/client/playlists.rs) independently, uncached. Playback and import fetch tracks again. | Four opens of a one-page playlist can cost eight upstream calls before playback. The five-minute screen-sync throttle is for the user's mirrored playlists, not public browsing. |
| [Discover](../src/qobuz/discover.rs) caches genres for 24 hours, feeds and dedicated radio for 15 minutes, similarity for 1 hour. Dynamic suggestion POSTs bypass KV. | Repeated identical suggestion inputs can hit Qobuz again. Final radio queues should still vary. |
| [Artwork](../src/media/art.rs) stores resized files in `cache/art/` and clears its entire RAM map at 256 entries. The [remote handler](../src/media/server.rs) discards originals and has no disk budget or concurrent miss sharing. | A new size or codec can mean another download. [Web](../web/src/components/ui/artwork.tsx) and Flutter normally pass absolute CDN URLs through, bypassing even this cache. |
| [TanStack Query](../web/src/lib/query.ts) and Flutter's `lib/core/cache/swr_cache.dart` use separate freshness and persistence rules. Flutter's image manager forces a 30-day minimum on all `/media/art/` URLs. | Clients can disagree long after the server has refreshed. A mobile refresh currently does not necessarily refresh upstream data. |

## Shared metadata policy

Make every Qobuz operation choose a named policy at the provider boundary: persistent read, memory-only read, coalescing only, authoritative sync or uncached command. Keep typed wrappers for validation. Audit new call sites in tests; a GET is not automatically safe to cache, and a read-only POST can be.

### Initial windows

**Maximum age includes the fresh window**, measured since the last successful fetch or validation. Equal values mean no stale serving. Eviction may occur sooner. These windows apply to display metadata, never permissions or a guarantee of playability.

| Read | Fresh | Maximum age |
|---|---:|---:|
| Album, track and artist detail, biography | 7 days | 30 days |
| Confirmed artist-name and album matches | 30 days | 90 days |
| Confirmed misses for those matches | 24 hours | 24 hours |
| Catalog and public playlist search | 1 hour | 6 hours |
| Public playlist snapshot for browsing | 15 minutes | 24 hours |
| Discover genres | 24 hours | 7 days |
| Discover feeds and shelves | 15 minutes | 6 hours |
| Similar albums and artists | 6 hours | 24 hours |
| Dedicated radio candidates | 15 minutes | 1 hour |
| Dynamic suggestion candidates | 5 minutes | 5 minutes |
| Signed stream URL, RAM only | Up to 5 minutes, capped by known expiry | Same as fresh |

Keep the [recommendation seed map](../src/recommend/resolver.rs) distinct: its existing 30-day hit / 7-day miss maps identities, not availability. Bound or remove the unexpired RAM track shortcut so it cannot outlive the underlying data. Never use stale matches to make irreversible changes.

### Read path

1. Verify session and derive a versioned key from the operation, server-side account scope, normalized parameters and any response-affecting context. Use an unambiguous structured encoding, not concatenated query strings. Preserve order when meaningful. Digest sensitive inputs such as searches and listened IDs. Never include credentials or signed URLs in persistent keys, logs or diagnostics.
2. Store an envelope with fetch time and fresh deadline. Use the existing KV expiry for the hard deadline; no change to expiry semantics for other namespaces. Treat corrupt, incompatible or incomplete entries as misses.
3. **Fresh:** reuse. **Stale but permitted:** return immediately and schedule one bounded refresh. **Missing, hard-expired or freshness required:** join or start a blocking fetch. A client reload revalidates with Tacet; it does not flush the shared cache.
4. Use one flight per key and generation across foreground, refresh and prewarm. Recheck the cache after becoming leader. An authoritative read after a write must bypass prior results **and** earlier flights; join only a fetch started after the required revision. The producer owns fetch, decode, validation, generation check and publication **before** releasing waiters. A cancelled tab must not abort other callers. Put deadlines, bounded concurrency and shutdown cancellation on shared tasks. Don't hold SQLite or credential locks across network I/O.
5. Drop prewarm first on saturation, then defer background refresh. Reserve capacity for foreground reads; return a retryable error if a cold or hard-expired read cannot finish by deadline. Suppress per-key transient retries with jittered exponential backoff (initially 1s to 5min). Honor the full upstream `Retry-After` even beyond today's 60s cap, rechecking the shared cooldown before each dispatch. Never extend maximum age on failure. Do not cache malformed results, timeouts, rate limits or authorization failures as misses. On confirmed removal evict the obsolete record. A confirmed session rejection blocks account reuse until reauthentication; a confirmed resource denial purges that resource and blocks stale reuse until authorized again. Persist these invalidations across restart. A cached display cannot detect an unseen revocation; never use it as authorization. On disk failure, serve validated results if safe and report degraded persistence.
6. Overlay current library and session state at response time. Recheck availability before playback, import or mutation; if a fresh decision is required and unavailable, fail explicitly rather than substituting stale data.

### Canonical requests and writes

- **Artists:** provisionally fetch one 200-album candidate window by resolved provider ID, reuse artist extras independently, then apply `additionalOnly` and the display limit. Measure bytes and latency before enabling broad prewarming. Never silently substitute filtered results for an unfiltered request. Give both clients the same semantics for equivalent views.
- **Pages:** share equivalent requests, not arbitrary slices. Keep genre filters, ordering, offsets and cursor semantics intact. [Discover](../src/qobuz/discover.rs) must return the raw provider continuation even if filtering empties the page.
- **Public playlists:** share a complete ordered snapshot for browsing, playback and import, subject to the revision contract below. Coalesce metadata and page reads independently of the user's playlist mirror.
- **Personalization:** cache provider candidates, not final queues. Include seeds, listening context, mode and count for dynamic suggestions. Apply current history, cooldowns, exclusions and ranking afterward.
- **Favorites and owned/subscribed playlists:** keep the catalog as the synchronized read model. Explicit syncs and post-write verification bypass browsing TTLs. Serialize conflicting writes, invalidate affected reads on success or uncertain upstream outcome, and prevent pre-write flights from repopulating them. Never cache login, OAuth, mutations or their failures.

### Public playlist revision contract

Guarantee **the order the client saw**, not an instantaneous view of Qobuz. Preserve unavailable positions as disabled placeholders and distinguish repeated copies of a track by occurrence. Reject missing pages, inconsistent totals, conflicting repeated occurrence IDs or a page cap reached before completion. Check provider revisions across pages if available. The current decoder has no reliable snapshot token: equal totals cannot prove consistency during a concurrent reorder. Do not claim atomic provider snapshots.

Return an opaque `snapshotRevision` over account scope, playlist ID and ordered occurrence/track identities and availability. Require it for a new explicit public queue source (replace and append) and public import. The existing `playlist` source addresses a library playlist only; never silently substitute a local mirror for the public snapshot or vice versa. Reject missing revisions with 400. On expiry, eviction or required verification, rebuild and compare before acting. If the revision differs, return `409 PLAYLIST_CHANGED` without queue or library changes; reload and require reselection. If validity cannot be established, fail rather than guessing. Keep [v2 start-index rules](api-client-parity.md). Import the confirmed order, not a fresh unrelated selection; reject unrepresentable rows rather than silently shifting positions.

### Sessions and derived data

Use a durable, opaque account epoch for persistent namespaces and a process-local generation for in-flight work. Preserve a matching session across restart; rotate on logout, account change or an unverified token replacement, including environment overrides. Commit credentials, environment override marker, provider visibility and epoch in one catalog transaction before exposing new credentials; never persist an environment secret. If ownership cannot be proven, including legacy unscoped caches or incomplete recovery, discard reuse. No cross-database transaction is needed: the catalog epoch makes old keys unreachable. Deleting old keys is cleanup, not the isolation mechanism.

Capture credentials, epoch and generation together. Validate them on every page and before returning results. Serialize final catalog/import and queue commits with account changes; checking only before an await is insufficient. Never tag old data with the generation at completion. Fence late returns as well as writes, including RAM tracks, signed URLs keyed by track and effective format, prewarming and playlist sync. Invalidate affected format entries on quality changes. Apply the same rule to account-derived [daily picks](../src/dailypicks/mod.rs), [mix shelves and details](../src/mixes/mod.rs) and [release feeds](../src/releases/mod.rs). Retain date, library and model dependencies where applicable. A persisted daily row or a deep-linked mix must not resurrect another account's results. Only public image bytes may be shared. Private artwork is out of scope for the first release; omit it rather than exposing it through unauthenticated media routes.

## Artwork is a separate cache

### URL contract

Return server-relative `artworkUrl` values such as `/media/art/qobuz/<opaque-id>`. Clients append `?w=400` for lists or `?w=1000` for detail and resolve against the selected server. Project provider references in the [queue manager](../src/queue/manager/mod.rs) **before** building renderer metadata. Cast, UPnP and LinkPlay need an absolute URL with a reachable Tacet origin, not loopback. Preserve relative-player mode for browser, desktop and Flutter. Preserve existing local `/media/art/{id}`, station logos and renderer-specific external artwork behavior.

- **Provenance:** register only public artwork descriptors obtained from trusted provider responses. A [playlist input](../src/api/tests.rs) can pair an arbitrary URL with a real Qobuz track ID. Neither that ID nor an allowlisted host establishes provenance. Never register a URL supplied by a caller or blindly promote a legacy row. Recover legacy mappings from validated provider data by entity ID; use a placeholder until available. Retire `/media/art/remote?url=…` at the contract cutover.
- **Identity:** derive a deterministic opaque ID from a versioned canonical public provider descriptor, not the current server origin or an expiring URL. Persist vetted candidate URLs before [image selection](../src/qobuz/types.rs) discards alternative sizes, including playlist images. Where only a verified single source survives, accept its resolution pending normal metadata refresh. Serve unknown IDs as 404, never as instructions to fetch a URL.
- **Lifetime:** persist source mappings separately from byte eviction. Re-register from trusted descriptors when projecting library, playlist, history, queue and cached metadata rows. Retain referenced mappings; sweep unreferenced ones after 90 days. Bound index growth with a separate configurable quota; on saturation reclaim unreferenced rows first, then decline new registrations. On index loss rebuild lazily from trusted records. If registration cannot be persisted, omit the URL and report degradation, never fall back to a raw CDN URL. Metadata reads must not wait for image downloads.

Cover albums, artists, tracks, playlist covers and mosaics, Discover, mixes, search, suggestions, queue and Now Playing, SSE, player commands, OS media metadata and ambient backgrounds. Use one projection rule, not per-screen URL rewrites. Preserve the source internally so persisted rows do not depend on a hostname or cache file.

### Files, limits and misses

```text
<data-dir>/cache/
  cache.db                shared metadata KV
  art/index.db            source mappings, validators, content IDs, sizes and access times
  art/originals/          validated source files, keyed by content hash
  art/variants/           content hash + width bucket + actual format + encoder version
  transcode/              existing audio cache, unchanged
```

- Start with **2 GiB configurable disk** for originals and variants combined, **64 MiB RAM** for encoded hot data, incremental LRU eviction by bytes. Track temporary and in-progress bytes. Evict regenerable variants first when practical. Keep in-use files safe. Pre-existing local files must be accounted for or reclaimed without deleting library originals.
- Download lazily, once per source. Choose a single adequate source for both widths rather than blindly selecting the first Qobuz size; never upscale. Share one download across sizes and formats and one encode per variant. Reuse originals after restart. Keep JPEG for compatibility, WebP on explicit support and `Vary: Accept`. Defer 2000px until measurements justify it.
- Limit downloads and image processing separately, including total decoded memory. Keep the existing 10 MiB download, 8192px dimension and 40-megapixel ceilings. Restrict every hop to trusted HTTPS image origins and public addresses at connection time, including redirects; a DNS preflight alone is insufficient. Reject credentials, unsupported formats and invalid bytes. No provider tokens sent to the CDN. Never serve unvalidated originals.
- Perform blocking file and codec work off the async runtime. Write temporary files then atomically rename; publish the index only after success. Recover from partial writes, orphan files and missing/corrupt entries. Keep the last known good image on transient refresh failure. A confirmed missing source gets at most one hour of negative caching.
- Start with remote freshness of 30 days for covers, 7 days for mutable portraits and playlists, maximum age 90 days. Revalidate with upstream ETag/Last-Modified where available. A changed source updates the content pointer. Garbage-collect superseded variants and palettes only when no other source references the content and no reader is using it, except for normal byte eviction. Don't redownload a source just to change width or codec.
- A stable source ID is **not** a content hash. Verify existence and select the actual representation before evaluating `If-None-Match` (weak comparison, lists and wildcard). Key the ETag by served bytes and persist the actual codec: a JPEG fallback must never be stored or replayed as WebP. Default to JPEG without explicit WebP support. Send correct MIME and `nosniff`; repeat ETag, `Vary: Accept` and freshness headers on `304`.
- For mutable routes cap client `max-age` at one day and the remaining fresh time. Send `no-cache, max-age=0, must-revalidate` when stale: Flutter's pinned cache manager can ignore zero max-age alone. Reserve year-long `immutable` for truly content-addressed URLs. On changed bytes, include the new content revision as a query hint in subsequent metadata. This changes the client image and palette key, not source identity; old hints still resolve the current representation. Never use caller-supplied hints as disk keys.

**Optional follow-up:** calculate palette swatches once per content hash and algorithm version, using the existing `artworkColors` convention where suitable. Don't block metadata on image loading. Clients keep gradients, contrast and animation decisions and a fallback when swatches are absent. Preserve existing radio swatches.

## Client contract and operations

Keep instant navigation, disk reuse, native image caches and small-to-large placeholders. Remove Qobuz-specific freshness overrides, especially Flutter's assumption that every `/media/art/` path is immutable. For assembled JSON, default to private revalidation, not provider TTLs. A validator must cover all contributing state, including live library overlays; omit it if that cannot be guaranteed. Don't persist signed URLs or private responses in shared HTTP caches.

Expose the opaque epoch in Qobuz status, snapshots and status events. Scope client stores by server identity and epoch. Compare before restoring cached account data, on reconnect and on account change, not just by username. Purge incompatible persisted data on cutover and cancel or ignore late responses. Use existing SSE invalidations for library and playlist changes. Revalidate visible metadata on foreground and at most five minutes apart while visible; batch refresh notifications by affected operation, not one event per image. On a new artwork revision, refresh decoded-image and [palette](../web/src/lib/ultrablur.ts) keys on both platforms, including Flutter's ambient backdrop. Ignore obsolete extraction results. A cache hit must not hide a favorite toggle on another device.

Use host-only `GET /api/v2/diagnostics/cache` with fixed operation labels: fresh/stale hits, misses, joined flights, actual upstream attempts including retries, refresh successes/failures, rate limits, image downloads/encodes, bytes, evictions and persistence status. Count user demand separately from prewarm. No raw keys, queries, URLs, identities, tokens or artwork. Log the memory fallback at startup. Start with read-only diagnostics, not a global flush button.

## Delivery and acceptance

1. **Baseline and fencing:** add counters, fake clock and mock-provider tests. Ship durable session transitions and epoch-aware client invalidation before activating shared account data. Audit derived caches. Keep unrelated KV namespaces unchanged.
2. **Album pilot:** introduce policy envelopes and bounded shared refresh for albums only. Verify concurrency, cancellation, failures and cold/warm restart. Expand to artists, search, Discover and stream URLs one operation at a time. Disable a failing policy by falling back to a fresh read, never by disabling session checks.
3. **Playlist contract:** ship snapshot revisions, source distinctions and invalidation together, including clients and mock-provider tests. Roll back as a unit, not by ignoring a required revision.
4. **Artwork contract:** build the index and variant store, verify recovery and update client cache managers before activating projections. Migrate renderer and OS metadata too. Keep server and app changes coordinated.
5. **Verify and tune:** compare upstream attempts, bytes, latency and disk use under the same scripted workload before/after. Roll out with cold caches, not a required full-library download. Defer expanded prewarming and palettes until measurements justify them.

Follow the coordinated breaking v2 policy, not per-feature probes. Before the first incompatible wire change, add a required contract revision to `/info` and update supported clients to reject mismatches before restoring caches. Older clients that predate this check must be stopped and upgraded together; reload browser bundles. Test mismatch rejection in both directions for revision-aware builds. Back up the stopped data directory; restore the matched build set and backup on incompatible rollback. Never reuse an unverified cache namespace.

Use independent clients against a local mock provider and CDN, controllable clock, temporary on-disk databases and fake renderers. Count **upstream HTTP calls**, not just cache hits.

| Scenario | Required result |
|---|---|
| Four simultaneous cold album opens; restart and repeat | One album fetch, then zero. Cancelling the first client does not strand waiters. |
| Artist detail on web and Flutter plus prewarm | One canonical discography fetch; correct independent limits and exclusions. |
| Four playlist opens, then play/import | One browse snapshot build, one call per necessary page. Count any required verification separately. Same-length reorder, mirror collision and truncated pagination cannot silently change the selected row. |
| Expiry, timeouts, 429, 401/403 and malformed responses | One refresh per key; respect cooldown and hard expiry; never reuse denied data or cache transient misses. |
| Favorite toggle, logout, switch between pages or before import commit, crash during credential transition | Fresh overlays without metadata refetch; after restart no stale publication, cross-account data or old stream URLs. |
| Four cold cover requests across JPEG/WebP and both widths | One source download, at most one encode per variant. Zero CDN calls after warm restart; variant eviction alone requires no download. |
| Replacement portrait, conditional GET and encoder fallback | Test real Flutter disk/decoded-image behavior, both palette caches, stale and 304 headers, JPEG MIME after restart and no 304 for missing sources. |
| Forged playlist URLs, unknown IDs and unsafe redirects | No untrusted upstream fetches or private artwork disclosure. |
| Disk pressure, lost index, shared content and crash | Bounded storage, recoverable files and no deletion of another live source's mapping. |
| End-to-end screens and renderer metadata | No direct Qobuz artwork fetch from first-party clients. Test different server origins, reachable absolute renderer URLs, relative player mode, local art and radio. |

Run `mise run check` and `mise run desktop-check` here and `mise run check` in `tacet-mobile` for implementation changes. Keep the [OpenAPI contract](../src/api/openapi.yaml) and shared response fixtures in the same change as each wire-format update.
