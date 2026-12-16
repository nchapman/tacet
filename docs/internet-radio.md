# Internet Radio

The Radio screen plays live broadcasts. This is separate from [track, artist and album radio](recommendations-and-radio.md), which build queues of songs.

## Catalog releases

Every server binary, including the Docker image, embeds a compressed copy of the [Tacet Radio](https://github.com/nchapman/tacet-radio) station catalog (schema 4) and collections (schema 1). Builds do not download radio assets, and browsing the catalog does not require GitHub access. Playing a broadcast still requires access to the station.

On first use, Tacet serves the last good download from the server cache, or the embedded edition if that cache is empty, evicted or invalid. It checks GitHub's latest release in the background on first use of the embedded edition and when the cached download reaches 24 hours old. Concurrent requests share one check, and Tacet resolves the release tag once so both files come from the same edition. If a download fails or either file is invalid, the current edition stays available and the running server waits another 24 hours before checking again. No checks run while Radio is idle.

A successful refresh replaces the in-memory index and saves both files together in `cache/cache.db` for the next launch. This cache entry only contains public release metadata and its download time. The web client refreshes home shelves separately and may show the previous edition until its next request.

### Local override

Set `TACET_RADIO_CATALOG` to the path of a staged release directory or its stored `.v1.zip` archive before starting the server. For example, from a checkout next to `tacet-radio`:

```sh
TACET_RADIO_CATALOG=../tacet-radio/data/release-candidate.v1.zip ./tacet
```

The server reads both files in place, without extracting the archive or using the embedded or downloaded editions. Use a read-only mount in Docker. Restart after switching releases to bypass the 24-hour in-memory cache. If a reload fails, Tacet retains the last working local index in memory. Unset the variable and restart to resume automatic updates. This setting only changes the catalog source, not live directory searches or playback.

Only local releases include station artwork. The server checks each requested PNG against its SHA-256 name. Hosted stations and missing images use generated covers. Station and track responses can carry `artworkColors` (up to three `#RRGGBB` swatches in order of coverage), even without an `artworkUrl`. The web player uses these for generated covers and ambient backdrops without fetching third-party logos. When testing a release, use a separate `--data-dir` if you don't want the normal favorite and recent station ID reconciliation to apply to your library.

### Updating the embedded edition

The checked-in assets under `src/api/radio_catalog/baked/` come from [20261216.0](https://github.com/nchapman/tacet-radio/releases/tag/20261216.0). To update the pin, download `catalog.json` and `collections.json` from the same tagged release, verify their SHA-256 digests against GitHub's release asset metadata, then run the following from the repo root with `RELEASE` pointing to the verified directory:

```sh
for f in catalog.json collections.json; do
  gzip -n -9 -c "$RELEASE/$f" > "src/api/radio_catalog/baked/$f.gz"
done
```

Update the tag here, the pinned digests and edition checks in `src/api/radio_catalog/tests/refresh.rs`, and run `cargo test --locked --lib radio_catalog::tests::refresh`. Rust embeds the files directly; no extra Docker layer or build-time download is needed.

[Tacet Radio](https://github.com/nchapman/tacet-radio) © 2026 Nick Chapman. Original catalog work is licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The bundled JSON is compressed without editorial changes. Station data from [Radio Browser](https://www.radio-browser.info/); see [third-party credits](https://github.com/nchapman/tacet-radio/blob/main/src/tacet_radio/THIRD_PARTY.md). No artwork or broadcasts are included.

## Discovery and privacy

All paths below are relative to `/api/v1/radio`. Discovery returns display metadata, not raw catalog records, stream URLs or claims about stream quality. It never opens a stream.

- `GET /home` returns the public station count, featured and world shelves, collection summaries, filters and popular genres. The server picks a daily fallback for featured stations. Refresh daily without persisting the response.
- `GET /stations` accepts `query` (up to 512 characters), `collection`, `genre`, `country` (two-letter code), `language` and `sort` (`relevance`, `asc` or `desc`). The default is relevance, or editorial order within a collection. The response includes global filters covering saved and live stations and, when selected, the collection summary.
- `GET /stations/{id}` resolves a catalog ID, known alias or cached or saved directory ID. It never triggers a Radio Browser lookup.

The web app requests local matches immediately. After **300 ms** without typing, it can repeat the request with `includeDirectory=true` for merged [Radio Browser](https://www.radio-browser.info/) results. Only trimmed queries of 2–120 characters qualify, never empty searches or collection searches. Wait for home to validate a selected collection before sending its ID or filters; don't issue an unscoped search while waiting. An unknown collection returns 404. Only unambiguous Radio Browser UUIDs link directory results to catalog stations, never names alone.

**Find local stations** offers manual selection or an opt-in GeoIP estimate. Only the latter contacts `icanhazgeoip.com` from the browser. The app discards the IP and postal code. `GET /nearby` accepts `lat` and `lon` together and/or `country`, plus optional `region` with a country. Send neither city nor location accuracy. Set `includeDirectory=true` to share the selected area, including supplied coordinates, with Radio Browser.

The server ranks stations within 80 km, preferring consistent catalog coordinates over directory pins. Distance comes first, then votes and clicks for ties. Even one match is enough. Otherwise the server tries the supplied region, then country. Label the shelf using the returned `level` (`nearby`, `region`, `country` or `none`) and optional `maxDistanceKm`. Locations are approximate.

Both `/stations` and `/nearby` default to `includeDirectory=false`, `offset=0` and `limit=36` (1–100). Advance `offset` by the number of stations returned until reaching `total`, the matching count before pagination. If `directoryUnavailable` or the nearby `level` changes between pages, restart from offset zero to avoid skipping or repeating stations. Live results are bounded samples. If a live lookup fails, `directoryUnavailable` flags the partial result. If no usable catalog is available (for example, a missing local override), `/home` returns 502 or 504, but saved and opt-in live results remain available.

Do not persist search queries or nearby coordinates. The server caches directory requests in memory for up to five minutes and clears expired entries every five seconds, even when idle. Reverse proxies should avoid logging query strings.

## Library and playback

- `GET /library`, `PUT /favorites/{stationId}` and `DELETE /favorites/{stationId}` return shared `favorites` and `recent` ID lists plus optional `stations` with the same `RadioStation` metadata as discovery. The library works without the catalog, including saved directory snapshots. Invalidate the library cache after home loads to pick up catalog metadata. Resolve favorite hearts using known library metadata: either list may contain a station's `id` or one of its `aliases`.
- Only favorites and confirmed playback starts persist private station snapshots. Discovery, probes and media requests alone never add a recent.
- `GET /directory` remains available for direct Radio Browser lookups, but the web app doesn't use it. Supply one of `?query=CBC`, `?lat=49.88&lon=-119.49&radiusKm=80` (1–250 km), or `?country=CA&region=British%20Columbia` (region optional).
- Use an existing catalog ID or `rb-<lowercase UUID>` as `source.stationId` with `source.type` set to `radio` in the zone queue. No client-provided stream URL is accepted. The server reuses a recent result or looks up the UUID, falling back to a saved record if the directory is unavailable.
- For a directory station, Tacet inspects the actual source before choosing the renderer format. A stale resolved URL can fall back to the original URL. Directory codec, HLS and bitrate fields are not required or trusted. The media relay checks the response again, including public addresses, redirects, playlist targets and content. `HEAD` does not open a stream.
- Direct audio normally passes through. Only a qualifying direct `icy-br` above the requested lossy preset permits encoding. Supported live HLS uses FFmpeg in copy mode with pipe input. Explicit AAC variants are ranked by bandwidth, not treated as bitrate evidence. Encrypted, discontinuous and partial-segment HLS are unsupported. A listing is not a playback guarantee.

### Live relay buffering

Each listener has a FIFO of up to 32 chunks of 4 KiB each (128 KiB of queued audio at most) after passthrough, HLS remuxing or transcoding. The first audio goes out immediately. When a client briefly stops reading, the relay can keep reading ahead. A full queue slows the producer instead of dropping encoded bytes. This is not a fixed playback delay: a fast reader can drain the queue, so the player still needs its own jitter buffer.

Direct and plain M3U/PLS passthrough can reconnect to the validated audio endpoint after a transient interruption. Only MP3 and ADTS AAC streams without a declared content length qualify, including on each reconnect. HLS starts with the last two available segments when possible, retries transient fetch failures, and checks again after half a target duration if a playlist hasn't advanced. Bounded HLS restarts keep the same response and queued audio. Only sustained output restores the restart budget; a stall after the last audio does not count. Disconnecting cancels pending recovery.
