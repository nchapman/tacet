# Multi-room speaker support — research

Status: research / decision input. No implementation committed.
Date: 2026-12-05.

**Product decision (2026-12-05):** grouping works **only per protocol** — a
group exists only where a native sync protocol provides it (Linkplay
multiroom, Songcast, Cast groups). The UI must state this plainly: every
group is labeled with its sync technology, and devices without a native sync
protocol simply have no grouping affordance. tacet does not pretend to offer
anything more.

Multi-room here means **synchronized playback**: the same content playing
time-aligned across several speakers, grouped by the user. (Multi-*zone* —
independent content per device — already exists and is not what this doc is
about.)

## 1. The structural fact: no single protocol spans all devices

| Device | Linkplay group | Songcast | Cast group | AirPlay 2 | Snapcast |
|---|---|---|---|---|---|
| WiiM Ultra | ✓ (leader-capable) | ✗ | ✓ | ✗ (hardware limitation) | ✗ |
| C10 speaker | ✓ (if Audio Pro/Linkplay — verify) | ✗ | ✗ | ? | ✗ |
| Chromecast-class devices | ✗ | ✗ | ✓ (Google Home-managed) | ✗ | ✗ |
| Xbox | ✗ | ✗ | ✗ | ✗ | ✗ |
| Mac desktop app | ✗ | ✓ (embedded tacet-endpoint) | ✗ | ✗ | not shipped |

Consequence: the realistic model is **per-technology groups** (a Linkplay
group, a Songcast group, a Cast group), optionally presented under one "group"
abstraction in the UI. Cross-technology *sample-accurate* grouping (Mac app +
WiiM Ultra) is not achievable and must not be promised.

## 2. What already exists in the codebases

### tacet-endpoint / openhome-rs (the multi-room machinery is mostly built)
- **Songcast sender works**: pre-volume PCM tap, timestamped ~5 ms UDP packets,
  track metadata broadcast (`crates/tacet-endpoint/src/songcast.rs`,
  `openhome-songcast/sender.rs`). Up to 4 unicast slaves or N receivers on one
  OHM multicast channel.
- **Songcast receiver works**: closed-loop drift compensation (PI controller on
  ringbuffer occupancy + sender `skew_ppm` feedforward), pre-buffer to
  `playout_at`, ±1000 ppm clamp (`crates/tacet-endpoint/src/songcast.rs`,
  `openhome-songcast/clock.rs`). This is real sample-level sync machinery.
- **Control-point orchestration API exists but is unused**:
  `openhome-client` ships `ReceiverClient::set_sender(uri)` (the same action
  Linn's app uses for "Group With") and a room `Topology` grouping API
  (`openhome-client/src/topology.rs`). The tacet server references neither.
- **No leader/follower election anywhere** — grouping is implicit: point N
  receivers at one sender URI. Someone has to decide who leads.

### tacet server
- **Zero Songcast references** in `src/` (`openhome-songcast` is not a dep).
- **No group/multi-device playback path at all**: every route is
  `/api/v1/zones/{zoneId}/...`; the only multi-zone op is
  `/zones/{id}/transfer` (move playback). No "play to N devices" code.
- **Cast**: per-device zones only (`cast:{uuid}`); no mDNS group modeling.
- **Linkplay**: per-device SOAP queue control only; no multiroom commands.
- **OpenHome**: per-device `Controller`; `set_next_uri` unsupported; no
  Receiver/Sender usage; Time service polled read-only.
- **No clock sync of any kind** server-side (no PTP/NTP/latency alignment).
  The only timing machinery in the ecosystem is Songcast's sender timestamps.

### Web UI
- Single `activeZoneId` per tab; Spotify-Connect-style output picker with
  per-row transfer. No multi-select, no grouping concept.

## 3. Protocol options, ranked

### Rank 1 — Linkplay/WiiM native multiroom (HTTP group API)
Documented by Arylic (Linkplay's module vendor): host/guest model,
`multiroom:getSlaveList`, `multiroom:SlaveKickout:<ip>`, `multiroom:Ungroup`,
slave volume, join via `ConnectMasterAp:JoinGroupMaster:<host_ip>` sent to the
guest. The maintained `python-linkplay` library (Home Assistant) implements
full leader/follower orchestration with these exact commands, proving a
control point can create/manage/dissolve groups without the WiiM app.
- Covers: WiiM Ultra, C10 (if Audio Pro), other Linkplay gear.
- Sync: vendor-managed; WiiM firmware adds per-source group delay adjustment.
  Millisecond-level, user-trimmable — not advertised as sample-accurate.
- Lossless: leader decodes and re-streams. **Group sample-rate ceiling is
  unverified** (community reports suggest 48 kHz) — must be measured on real
  hardware before committing UX.
- Cost: lowest of all options — a handful of HTTP GETs on the existing
  Linkplay module + group-state polling (no GENA event for topology).
- Risks: unofficial-but-stable API; `wmrm_version` incompatibility between
  mixed-vintage Linkplay fleets must error gracefully.

### Rank 2 — Songcast via the openhome-rs stack
- Covers: every tacet-endpoint instance (the Mac desktop app embeds
  tacet-endpoint + tacet-audio), Linn players (Davaar+), upmpdcli/sc2mpd
  receivers. **Not** WiiM/Cast/Sonos/Xbox — and note OpenHome ≠ Songcast
  receiver; check for `Receiver:1` in the device description.
- The only option that is **bit-perfect hi-res end-to-end** and fully under
  our control — matches tacet's lossless-first stance.
- Integration is server-side control only (`ReceiverClient::set_sender`
  already exists); endpoints already ship sender+receiver.
- Use **OHU unicast** by default: multicast over WiFi is a documented failure
  mode (upmpdcli's author reports constant drops). Unicast hi-res costs
  ~4.6 Mbps per receiver at 24/96 — fine on modern WiFi, but hi-res × many
  rooms deserves a UI warning.
- Sync accuracy: designed for sample-level alignment; real-world skew over
  WiFi is **unmeasured on our stack** — validate before shipping claims.

### Rank 3 (opportunistic) — Google Cast groups: consume, don't manage
- Cast groups appear as virtual mDNS devices (`MULTIZONE_GROUP` capability,
  port ≠ 8009); casting to one is ordinary CASTv2. Group creation/management
  exists **only** in the Google Home app — no public Cast SDK group API
  (confirmed by the pychromecast maintainer).
- Worth it only if `oxicast` discovery already surfaces group devices; then
  list them as castable, labeled "managed in Google Home". No group CRUD.
- Grouped playback reportedly resamples to 48 kHz and can drift on leader
  change (community reports, unverified).

### Do not build
- **AirPlay 2 source**: AP2 needs HomeKit-style pairing (pyatv's RAOP is
  AirPlay 1 only; OwnTone is the one proven open-source Linux AP2 source —
  C, years of reverse engineering). Ceiling is ALAC 16/44.1, below our
  promise. And the WiiM Ultra has **no AirPlay at all** (official FAQ:
  hardware limitation), so it would group almost nothing in a real household.
  If a user needs AP2 speakers: "run OwnTone alongside" — an integration
  note, not a feature.
- **Snapcast**: best sync accuracy (<0.2 ms typical) and lossless, but only
  groups machines running a snapclient — none of the target speakers can run
  one, and our Songcast endpoint already covers DIY endpoints. Embedding is
  off the table on licensing alone (GPL-3.0 C++). At most, document
  "pipe tacet output to snapserver" as an external recipe.
- **Sonos S2 / DTS Play-Fi / Bluesound**: grouping is reachable for Sonos
  (unofficial local API, SoCo demonstrates it) and BluOS (documented HTTP
  API), but both are third grouping dialects with no hardware demand. Defer
  until users ask.
- **Server-side start-offset "sync" across plain UPnP renderers**: structurally
  impossible to do well — per-device `SetAVTransportURI`→`Play` latency varies
  by hundreds of ms unreported, renderers buffer unpredictably, no shared
  clock, independent DAC clocks drift tens of ppm. Realistic accuracy
  50–500 ms = audible echo. "Group control" (one queue, one transport,
  per-room volume) over plain UPnP is shippable; *synchronized* playback over
  plain UPnP is not. There is no real UPnP/DLNA grouping standard (Qplay is
  dead; Songcast is the only open specified scheme in this family).

## 4. How to organize the feature (proposal)

### Data model
- **Group as a first-class entity** distinct from zones: a group has members
  (zones), a technology (`linkplay` | `songcast` | `cast-group`), a leader,
  and per-member volume. Groups are persisted (device-settings style) so they
  survive restarts.
- Linkplay groups: server-side orchestration via the HTTP API; poll
  `getSlaveList` for topology truth.
- Songcast groups: server calls `ReceiverClient::set_sender(leader_uri)` on
  each follower; leader is whichever endpoint is already playing (or the
  first member designated leader). Verify `Receiver:1` capability before
  offering a device as a Songcast target.
- Cast groups: discovery-only projection; membership is read-only.

### API shape (sketch)
- `GET /api/v1/groups`, `POST /api/v1/groups`, `DELETE /api/v1/groups/{id}`
- Group transport mirrors zone transport (play/pause/queue on the leader;
  followers follow automatically per technology).
- Existing per-zone routes stay untouched — groups layer on top.

### UX requirements (per the product decision above)
- **Technology is always visible**: every group is labeled with its sync
  technology — e.g. "Linkplay multiroom", "Songcast", "Cast group (managed
  in Google Home)". No bare "Group" label anywhere; a user should never have
  to guess what kind of grouping a row offers.
- **Device picker multi-select**: checkboxes next to devices; "Play together"
  only offered when ≥2 devices share a sync technology. Mixing technologies
  in one selection is disabled with a short explanation ("Songcast groups
  can't include WiiM devices"), not silently split.
- **Ungroupable devices say so**: a device with no native sync protocol shows
  no grouping affordance at all (not a disabled "Group" button that implies
  it almost works). The device list simply presents it as a normal output.
- **Group row in the device list**: a group renders as its own output row
  (like a virtual device) with the technology label and member avatars;
  selecting it makes it the active zone-equivalent; transfer moves the whole
  group. Cast groups are marked read-only for membership (Google Home owns
  it).
- **Settings**: groups managed in a "Multi-room" settings section (members,
  leader, per-room volume, remove), each entry showing its technology and
  whether hi-res is preserved inside the group.
- **No cross-technology promises**: nothing in the UI implies a group spans
  protocols or that unsynchronized devices can be grouped.

### Suggested phasing
1. **Validate on hardware first** (no UX commitment): Linkplay group join/kick
   on Ultra + C10, measure group sample-rate ceiling; measure Songcast skew
   between two endpoints over WiFi; check `oxicast` group surfacing.
2. **Songcast groups** (smallest true-sync win, all our own code): server
   orchestration via `set_sender`, group API + picker multi-select.
3. **Linkplay groups** (widest device coverage): HTTP API wrapper, group
   state polling, UI.
4. **Cast-group consumption** if discovery already surfaces groups.

## 5. Open product decisions

1. **Is "group control" without tight sync acceptable for plain-UPnP
   leftovers** (same queue, independent clocks, honestly labeled)? Biggest
   scope decision. Recommendation: no — restrict grouping to
   Linkplay/Songcast/Cast-group members.
2. **Is hi-res required inside groups?** If Linkplay groups cap at 48 kHz
   (unverified), do we downsample transparently with a badge, or refuse
   hi-res in groups? Songcast groups remain the hi-res answer.
3. ~~Cross-technology groups~~ — **decided 2026-12-05**: per-technology
   grouping only, labeled honestly in the UI (see Product decision above).
4. **Is the C10 actually an Audio Pro C10 (Linkplay)?** Verify before counting
   it as covered.
5. **Xbox**: browser-player participation is unsynced — under the product
   decision it simply gets no grouping affordance; document as out of scope.
6. **Plain-UPnP "group control" without sync** (question 1 above): the
   per-protocol decision implies this is out of scope — devices without a
   native sync protocol get no grouping UI. Confirm when scoping the first
   implementation.

## 6. Validation checklist before implementation

- [ ] WiiM Ultra + C10: group join/kick/ungroup on current firmware;
      `wmrm_version` mismatch handling; followers that silently drop.
- [ ] Linkplay group sample-rate ceiling: play 24/96 and 24/192, inspect
      follower output.
- [ ] Leader playing tacet HTTP stream vs native queue — which drive mode
      keeps groups stable.
- [ ] Songcast: inter-endpoint skew over WiFi (log `playout_at` vs actual
      playout); `Receiver:1` presence check; leader-stop/promotion paths.
- [ ] `oxicast` discovery: does it surface `MULTIZONE_GROUP` virtual devices?
- [ ] Unicast bandwidth budget for hi-res Songcast groups on target WiFi.

## Sources

- upmpdcli manual (Songcast sender/receiver, CP compatibility, multicast-over-WiFi
  failures): https://www.lesbonscomptes.com/upmpdcli/pages/upmpdcli-manual.html
- Linn Docs, "Songcast": https://docs.linn.co.uk/wiki/index.php/Songcast
- Arylic Linkplay HTTP API docs (multiroom host/guest commands):
  https://developer.arylic.com/httpapi/
- python-linkplay (full group orchestration reference):
  https://github.com/velbus/python-linkplay
- WiiM FAQ — AirPlay unsupported on Ultra (hardware limitation):
  https://faq.wiimhome.com/en/support/solutions/articles/72000524939-is-airplay-supported-
- WiiM Ultra firmware notes (low-delay multiroom, per-source group delay):
  https://faq.wiimhome.com/en/support/solutions/articles/72000631650
- pychromecast (group detection) + issue #360 (groups only via Google Home app):
  https://github.com/home-assistant-libs/pychromecast
- Google Cast supported media (FLAC ≤ 96 kHz/24-bit):
  https://developers.google.com/cast/docs/media
- shairport-sync (receiver-only; AP2 lossless ≤ 24/48): https://github.com/mikebrady/shairport-sync
- pyatv supported features (RAOP = AirPlay 1; no AP2 auth): https://pyatv.dev/documentation/supported_features/
- OwnTone (the one open-source Linux AP2 source): https://github.com/owntone/owntone-server
- Snapcast (architecture, <0.2 ms typical deviation, GPL-3.0): https://github.com/badaix/snapcast
- SoCo (Sonos join/party mode, unofficial): https://github.com/SoCo/SoCo

Explicitly unverified (flagged in text): Cast-group 48 kHz resampling; Linkplay
group sample-rate ceiling; Sonos S2 format limits; numeric Songcast sync
accuracy on our stack. The first two shape the grouping UX and should be
resolved with an afternoon of hardware measurement.