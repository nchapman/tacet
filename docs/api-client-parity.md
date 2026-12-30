# Server API review: web and mobile

## Implementation status

The five findings below are the original audit, not an outstanding task list. Both clients now use these additive v1 contracts:

- `GET /api/v1/home` returns `libraryEmpty` and ordered, independently loadable sections. Flutter opts into Heavy Rotation and Discover with `include=heavy-rotation,discover`. Both clients refresh Played on `history.updated` and after event gaps. Radio library changes also send `{}`; unknown event names are ignored before decoding on Flutter.
- `GET /api/v1/search?q=…&tier=library|all` returns fast local results or a combined snapshot. `additionalOnly=true` applies the same catalog identities to `/api/v1/qobuz/artist`. Filtering precedes display limits within provider candidate windows (100 search hits, 50 playlists, 200 artist albums); a row can be short.
- `GET /api/v1/tracks/{id}/suggestions` owns seed exclusion, modes and radio fallback. The raw similarity and preview endpoints remain available.
- Queue replacement and insertion accept `{ "type": "mix", "mixId": "…" }`. Unresolvable IDs return `404 MIX_NOT_FOUND` without changing the queue.
- `/api/v1/info` advertises `home`, `recentlyPlayed`, `unifiedSearch`, `trackSuggestions` and `mixQueueSource` under `capabilities`. Older servers can still supply legacy Home and search results (which may overlap), and web can play track lists instead of mix IDs. Queue suggestions show as unavailable rather than rebuilding recommendations locally.

The served [OpenAPI document](../src/api/openapi.yaml) now covers all 124 explicit operations on 108 paths. `web/src/api/openapi.test.ts` compares methods and paths against the router and validates response fixtures shared with `src/api/tests.rs`. Both run under `mise run check` and in CI. These fixtures sample the contract; they do not verify every field on every endpoint.

## Original audit

Scope: Tacet `5e42e12` plus the Recently Played fix, and the Flutter client at `tacet-mobile` `dc7048b`. Client paths below are relative to `web/src/` and `tacet-mobile/lib/`. This is a source review of route coverage and selected end-to-end flows, not a certification of every response or a mobile runtime test.

**Boundary:** the server decides which items qualify, identity, deduplication, ordering, fallbacks, availability and command semantics. Clients choose layout, page size, input debounce, artwork sizes and how to render loading or error states. Audio hardware and permission handling stay on the device.

## Fixed: Recently Played

`GET /api/v1/library/recently-played?limit=24` returns `{ "items": [Album, …] }` in display order. The limit (default 24, maximum 100) applies to distinct album IDs across zones. There is no age or track-count cutoff. Every logged outcome counts, as in the former Played tab. A replay moves the album forward; event ID breaks same-second ties. Blank IDs are skipped. Current library metadata takes precedence, with a play snapshot for non-library albums. `/library/history` remains a paginated event log; Heavy Rotation is still a separate time-weighted ranking.

Use the returned order directly. Refresh on `history.updated` (an empty JSON object), and reconcile after a stream gap. The server emits after the write, not on a transport command. Web now consumes this contract. Mobile Home does not yet have a Played shelf.

## Findings, in recommended order

### 1. Home can incorrectly report an empty library on mobile

`features/home/home_screen.dart` fetches 90-day Heavy Rotation, added albums and Discover. `_isWithinRecentWindow` hides the added row when the newest album is older than seven whole days. `isEmptyLibrary` then uses row visibility, not library counts. A populated, older library with no qualifying plays and no connected Discover feed can display “Your library is empty.” Fetch failures can also turn into empty lists. Web `components/HomeView.tsx` uses different rules and also offers daily picks, mixes and personalized releases.

**Next:** expose a server-defined Home section list with stable IDs, order, eligibility and links to independently cacheable shelves. Reuse the existing endpoints; do not make recently played wait on Qobuz or model readiness. Distinguish empty, unavailable and failed sections. Use library status for actual library emptiness. Adopt Played on mobile and remove the client date gate. Test a populated library with no recent activity, a disconnected provider and a failed shelf.

### 2. Cross-source search and artist identity differ by client

`components/search/useUnifiedSearch.ts` merges two capped searches, strips accents and decodes synced/imported playlist identities. `features/search/search_dedup.dart` preserves accents and also filters albums by `inLibrary`. For example, “Beyoncé” and “Beyonce” match in one rule but not the other. `components/ArtistsView.tsx` uses yet another key: `normTitle` removes non-ASCII letters, so unrelated titles can both become empty and suppress valid releases. The server's `library_search` and `qobuz_search` in `src/api/handlers_library.rs` already do local lookup and some local substitution, but do not return a single resolved result across sources.

**Next:** share a server identity resolver across search and artist discographies. Prefer provider IDs and catalog identifiers, with conservative Unicode-aware matching only when needed. Deduplicate before applying section limits. Return separate local and additional remote sections, retaining a fast local-only request when the provider is slow. Test accents, non-Latin titles, distinct editions, imported playlists and matches beyond the first library page.

### 3. Queue suggestions duplicate the recommendation fallback algorithm

`components/player/QueueRelatedTab.tsx` and `features/shell/queue_related_tab.dart` both call track similarity, then conditionally request 25 radio-preview tracks, remove the seed and display up to 20. Web tests for an empty response **before** filtering; mobile tests **after** filtering. A response containing only the seed can produce different results. `similar_tracks_unified` returns similarity, not the final queue suggestions.

**Next:** let a queue-specific server operation return the final candidates, effective mode, available modes and fallback provenance. Keep explicit provider-only modes strict. Test a cold track, seed-only results, unavailable recommendations and provider errors. Leave the raw similarity and preview APIs available for other purposes.

### 4. Playing a mix requires a client to rebuild the queue source

`components/MixCard.tsx` loads mix detail and converts tracks into a list of IDs to send back to the server. `QueueSource` in `src/api/handlers_zones.rs` supports albums, playlists, tracks and stations, but not mixes. This costs a detail fetch on a cache miss and loses mix identity at the command boundary.

**Next:** accept a mix ID as a queue source, resolve its ordered tracks and starting index on the server, and define the expired-ID response. Preserve existing track-list playback for arbitrary selections.

### 5. API discovery and event contracts are incomplete

The served `src/api/openapi.yaml` is hand-maintained. Comparing explicit HTTP method/path registrations in `src/api/mod.rs` with operations under `paths` after this fix gives **121 operations on 105 paths vs 80 operations on 74 paths**. All documented operations have routes. The 41 missing operations include 31 wholly undocumented paths and two additional methods on `/api/v1/zones/connect`. Counts include `/api/health` and explicit media HEAD handlers, not implicit HEAD, the UPnP callback or the SPA fallback.

| Undocumented operations | Count |
|---|---:|
| Playlist CRUD, sync, import, copy, suggestions and track mutations | 12 |
| Daily picks, mixes, releases, history, stats and enrichment | 9 |
| Groups and relinking | 6 |
| Local/Qobuz media GET and HEAD, artwork GET | 6 |
| Qobuz playlist detail, unified similar artists/tracks and recommendation status/config | 5 |
| Saved renderer list/removal and external artwork | 3 |

Route coverage alone is insufficient. `ServerInfo` omits `hostname`, `serverId` and `tailscaleUrl` consumed by mobile. `SnapshotEvent` omits groups, enrichment and recommendations. `LibrarySearchResult` omits playlists. Document `ZONE_PRIVATE` (403) versus an unreachable zone (404) on control operations. `/info` has no feature indicator for the new shelf; older servers return 404.

Mobile `core/api/tacet_client.dart` decodes each non-resync event as an object **before** checking the event name. `radio.library.updated` currently serializes Rust unit as `null` in `src/api/radio_catalog/library.rs` and `src/queue/manager/sync.rs`. This triggers `onResync` and a reconnect in `core/state/tacet_session.dart` even on clients not using radio. The new `history.updated` uses `{}` to avoid this issue.

**Next:** prioritize the radio event compatibility fix and a test that unknown events do not trigger reconnects. Specify event payloads, invalidation rules and snapshot recovery. Backfill operations and schemas, starting with mobile-consumed routes, and gate new routes in CI with a method/path comparison and representative serialized response fixtures. Advertise optional capabilities so independently released clients can avoid unsupported calls.

## What already belongs on the server

Keep the current source resolution and playlist availability/start-index correction in `handlers_zones.rs`, transfer and group coordination, device visibility enforcement, playlist mutations and provider sync, radio catalog selection, and daily recommendation generation. Clients should consume their results rather than reimplement them. Local selection of a playback device, native audio-session behavior and responsive pagination are not reasons to introduce server-side UI state.
