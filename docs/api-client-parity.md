# Tacet API v2: upgrading the server and clients

Upgrade the server, desktop app and Flutter app together. Reload any browser tabs still running the old bundle. A v2 client checks `GET /api/v2/info` for **both** `apiVersion: 2` and `contractRevision: 2` before restoring any cached state; there is no `/api/v1` route set or fallback to the old feature probes. `/api/health`, renderer media URLs under `/media/` and UPnP callbacks remain unversioned. The [OpenAPI document](../src/api/openapi.yaml) is served at `/api/v2/openapi.yaml`.

Back up the stopped server's data directory before upgrading. Keep the existing database and queue files. Migration 13 records independent track favorites for partial albums. An old full album does not reveal which of its tracks were also favorited. **Run a successful Qobuz favorites sync before removing full albums** to recover those overlaps. A credential change can temporarily hide remote items until the new sync confirms membership. Restore the backup rather than opening a migrated database with an old server.

## Client responsibilities

The server decides content identity, eligibility, availability, ordering, fallback and queue behavior. Clients choose layout, debounce input, select the playback target and manage the native audio session. All paths below are relative to `/api/v2`.

| Task | Contract |
|---|---|
| Home | Load `/home` and render its ordered sections. Fetch each returned path independently; one failed shelf does not invalidate its siblings. Use `libraryEmpty`, not activity, to decide whether the library is empty. Flutter requests optional `heavy-rotation,discover` sections. |
| Recent activity | `/library/recently-played` returns distinct albums across zones in playback order. Refresh on `history.updated`; do not reconstruct the list from history pages. |
| Search and suggestions | Use `/search?q=…&tier=library` for local results and `tier=all` for the combined snapshot. Respect provider errors. `/tracks/{id}/suggestions` owns seed exclusion and fallback. |
| Paging | Send a positive `limit` within the operation's bounds and a nonnegative `offset`. Follow **`nextOffset`** when Discover returns `hasMore`, even after an empty filtered page. Genres return a page, not the whole filter list. Use `q`, `genreIds` and `zoneId`, not legacy aliases. |
| Album and track favorites | `inLibrary` is effective membership. Use `savedIndividually` for the independent track toggle. Removing an album leaves its individually saved tracks; removing a track favorite does not remove it from a saved album. |
| Queue sources | Send mix and playlist IDs to the server. For playlists, `startIndex` addresses the original list including unavailable rows; disable those rows without renumbering. Use track lists for arbitrary selections. |
| Public Qobuz playlists | Read `/qobuz/playlists/{id}`, then send `{type: "qobuzPlaylist", playlistId: 42, snapshotRevision: "…"}` as the queue source. Send the same numeric ID and revision without `type` to `/playlists/import-qobuz`. A missing revision is invalid; on `409 PLAYLIST_CHANGED`, reload and ask for a new selection. The `playlist` source is for library IDs only. |
| Cache identity | Verify the server ID and the Qobuz status `cacheEpoch` before restoring account data and on reconnect. Invalidate on epoch/authentication changes even if the username matches. Treat `authGen` as process-local. |
| Artwork | Resolve `/media/art/qobuz/{id}` against the selected server. Merge `w=400` or `w=1000` with any existing `v` hint; respect HTTP freshness. Do not construct CDN or remote-proxy links. Missing artwork is a placeholder. |
| Partial success | On `QUEUE_APPLIED_PLAYBACK_FAILED` or `PLAYBACK_BLOCKED` after a queue change, refresh the zone and address playback separately. Replaying an append can duplicate items. |

## Live state and playback

- `/events` starts with a snapshot. Replace visible state on `zones.updated` and accept same-revision updates for different parts of a zone. On `resync`, reconnect for a new snapshot. Ignore unknown event names before decoding their payloads. Invalidation-only events use `{}`.
- Hiding a group leader hides the group; hidden followers disappear from its visible members. Visibility is not control permission: a private visible zone may return `ZONE_PRIVATE` (403); hidden zones are not found (404).
- A player's `/players/{zoneId}/commands` connection supplies `streamId` in `connected`. Include that ID in every `/state` report. Stop using the old stream on replacement. The player token authenticates the player; it does not identify the current connection.
- Settings updates validate all fields and persist preferences together. A rejected patch is not a partial save.

## Checking the contract

`mise run check` compares registered methods and paths with OpenAPI, checks references and page bounds, and validates shared [response fixtures](../src/api/fixtures/responses.json) against serialized server responses and schemas. Explicit media HEAD handlers count; implicit HEAD, the SPA and UPnP callback do not. Run `mise run desktop-check` as well, and `mise run check` separately in `tacet-mobile`. Use local mocks and in-memory catalogs for provider and renderer tests.
