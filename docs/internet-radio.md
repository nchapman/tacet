# Internet Radio

The Radio screen plays live broadcasts. This is separate from [track, artist and album radio](recommendations-and-radio.md), which build queues of songs.

## Catalog releases

Set `TACET_RADIO_CATALOG` to the path of a staged release directory or its stored `.v1.zip` archive before starting the server. For example, from a checkout next to `tacet-radio`:

```sh
TACET_RADIO_CATALOG=../tacet-radio/data/release-candidate.v1.zip ./tacet
```

The server reads the release in place without extracting it or falling back to the hosted catalog on errors. Use a read-only mount in Docker. Restart after switching releases to bypass the one-hour catalog cache. Unset the variable to resume the default hosted release. This setting only changes the catalog source, not live directory searches or playback.

Tacet accepts only `catalog.json` schema 4. `GET /api/v1/radio/catalog` combines the stations with the ordered lists from `collections.json` (its own schema 1). The hosted catalog remains playable if the companion file is unavailable or invalid; the collections list will be empty. Local releases require both files. Playback respects the published stream order, skipping unsupported formats.

Only local releases include station artwork. The server checks each requested PNG against its SHA-256 name. Hosted stations and missing images use generated covers. When testing a release, use a separate `--data-dir` if you don't want the normal favorite and recent station ID reconciliation to apply to your library.

## Discovery and privacy

The editorial shelves and collections use [tacet-radio](https://github.com/nchapman/tacet-radio). Searching the full station list shows local matches immediately. After a 300 ms pause, queries of 2–120 characters also go through Tacet to [Radio Browser](https://www.radio-browser.info/). Collection filters stay local. Catalog matches come first; only unambiguous Radio Browser UUIDs link directory results to catalog stations. Names alone don't identify a channel.

**Find local stations** offers manual selection or an opt-in GeoIP estimate. Only the latter contacts `icanhazgeoip.com` from the browser. The app discards the IP and postal code. The tab remembers the estimate for up to 12 hours; a manual selection stays on that device until changed or cleared. Tacet sends the chosen area, including coordinates as supplied when available, to Radio Browser. Directory queries are cached briefly in server memory, not written to the library. Reverse proxies should avoid logging query strings.

Nearby means within 80 km of the selected point. Consistent catalog coordinates take precedence over live directory pins. Distance comes first, then votes and clicks for ties. Locations are approximate and directory pins can be wrong. Even one nearby result is sufficient. If there are none, a broader shelf is labeled by region or country. Search and nearby are bounded samples, not exhaustive listings.

## API and playback

- `GET /api/v1/radio/directory` accepts one of `?query=CBC`, `?lat=49.88&lon=-119.49&radiusKm=80` (1–250 km), or `?country=CA&region=British%20Columbia` (region optional). It returns `{stations: [...]}` with display metadata, not source URLs. Discovery does not open streams.
- Use an existing catalog ID or `rb-<lowercase UUID>` as `source.stationId` with `source.type` set to `radio` in the zone queue. No client-provided stream URL is accepted. The server reuses a recent result or looks up the UUID, falling back to a saved record if the directory is unavailable.
- For a directory station, Tacet inspects the actual source before choosing the renderer format. A stale resolved URL can fall back to the original URL. Directory codec, HLS and bitrate fields are not required or trusted. The media relay checks the response again, including public addresses, redirects, playlist targets and content. `HEAD` does not open a stream.
- Direct audio normally passes through. Only a qualifying direct `icy-br` above the requested lossy preset permits encoding. Supported live HLS uses FFmpeg in copy mode with pipe input. Explicit AAC variants are ranked by bandwidth, not treated as bitrate evidence. Encrypted, discontinuous and partial-segment HLS are unsupported. A listing is not a playback guarantee.
- `PUT` or `DELETE /api/v1/radio/favorites/{stationId}` and `GET /api/v1/radio/library` share favorites and recent IDs across controllers. The optional `stations` array supplies display details for directory IDs. Only favorites and confirmed playback starts persist private station snapshots. Discovery, probes and media requests alone never add a recent.
