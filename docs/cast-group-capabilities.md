# Google Cast group support — capabilities & network survey

Status: shipped — Cast groups are consumed as discovered outputs (see `src/cast/`, `src/groups/`). Historical research record.
Date: 2026-12-05. Companion to `multi-room-research.md`.

Scope: what Cast groups can and cannot do, what our network actually contains,
and what that implies for tacet's first grouping target. Grouping stays
per-protocol (product decision 2026-12-05): tacet consumes Cast groups; it
does not create or manage them.

## 1. Protocol capabilities (validated)

### Group lifecycle — Google Home app only
- Creation, editing, deletion, and ad-hoc "add speaker to playback"
  (Stream Expansion / dynamic groups) exist **only in the Google Home app**,
  on a phone or tablet — not even in the Chrome browser.
- No developer API exists (confirmed by the Cast team on Stack Overflow,
  pychromecast issue #432, and GHLocalApi — the local API used by the Home
  app has no group endpoints).
- Consequence: **tacet cannot create groups and should not try.** Groups are
  consumed as discovered outputs. Membership changes happen in the Home app.
- Editing a group while it is playing stops playback (Home app behavior).
- Speaker grouping requires firmware ≥ 3.73 on Nest devices (ours: 3.78.540761 ✓).
- `max_static_groups: 100` per device; `cloud_groups_supported: true` on all
  Google devices and the Q990F.

### Group anatomy
- A group is a **virtual device hosted by its leader**: same IP as the leader,
  its own port (≠ 8009; "Downstairs" uses 32066), its own UUID.
- mDNS: advertised on `_googlecast._tcp` as `Google-Cast-Group-<UUID-HEX>`
  with `md=Google Cast Group`, `fn=<group name>`, `ca` bit 32 set
  (32 = static group, 64 = dynamic group per the Play-services bit decode).
- **Members continue advertising individually** — grouping does not hide
  members from discovery (only stereo-pair members are hidden, via the pair
  bit; not present on our network).
- The group UUID is stable across leader handover; a new mDNS entry may be
  published on handover (pychromecast #377), so senders must re-resolve.
- A group is driven as **one Cast target**: a single channel to the group's
  address:port, Default Media Receiver, same LOAD/transport/volume protocol
  as a single device. No special group protocol — this is why consumption
  works with existing code.
- Sender-side classification heuristics (community, consistent): port ≠ 8009
  → group (pychromecast); `ca & 32` → group; `md` contains "Group" (AirConnect).

### Volume — per member, no group volume
- Google support: "To change the volume of speakers in a group, you'll need
  to adjust the speakers individually." Voice commands and touch controls
  affect only the addressed device.
- Open question for hardware testing: what does CASTv2 `SET_VOLUME` on the
  group channel do to member levels, and what level does the group report?
  (Unresolved even in the audiosync spec — gap (e).)

### Sync and delay
- Sync is receiver-proprietary; there is no public sync protocol. Independent
  sessions do **not** sync: casting the same URL to N devices starts hundreds
  of ms apart and drifts (ZigBee-Matter-Manager field notes). Groups are the
  only sync mechanism Cast offers.
- Per-device **"Group delay correction"** (Home app → device Settings →
  Audio): applies to every group containing the device, affects group
  playback only. Typical inherent speaker delay is 0–40 ms (Google).
  Maps to `eureka_info.multizone.audio_output_delay`; capability
  `set_group_audio_delay_supported` (Nest Hubs: yes; Nest Audio and Pixel
  Tablet: not advertised).

### Formats inside groups
- Google Cast media docs: FLAC up to 96 kHz/24-bit; audio codecs
  AAC/MP3/Opus/Vorbis/WAV.
- Music Assistant (mature Cast integration): single Cast players up to
  24/192, **Cast groups capped at 96 kHz**; rates above 48/16 are
  "unreliable on some devices despite being officially supported."
- Google's group FAQ claims playback reaches "all speakers in the original
  format" (archived copy) — i.e. no forced resample.
- The community claim that groups resample to 48 kHz is **unverified and
  contradicted** by the above; settle empirically with the test group.
- For tacet: hi-res inside a Cast group means downsample-with-badge or
  refuse (product decision #2 from `multi-room-research.md`).

## 2. Network survey (2026-12-05)

Probed via mDNS (`dns-sd`), `eureka_info` (8008/8443), a standalone 15 s
oxicast scan, and the running tacet server.

| Device | IP | tacet view | Cast built-in | Group facts |
|---|---|---|---|---|
| Kitchen Display (Nest Hub Max) | .55 | cast — **flaps** between individual zone and group zone | ✓ | Leader of "Downstairs" (`elected_leader: self`, local); `set_group_audio_delay` ✓; oem delay 0 |
| Master Bathroom speaker (Nest Audio) | .90 | cast | ✓ | Standalone; test device; `set_group_audio_delay` not advertised; oem delay 19700 |
| Upstairs speaker (Nest Audio) | .104 | cast | ✓ | Standalone; test device; same as .90 |
| Office Display (Nest Hub) | .79 | cast | ✓ | Standalone; delay capability ✓ |
| Will's Room Display (Nest Hub) | .73 | cast | ✓ | Standalone; delay capability ✓ |
| Pixel Tablet | .98 | cast | ✓ | Standalone; no `cloud_groups`; no delay capability |
| Q-Series Soundbar (Samsung Q990F) | .88 | **not discovered** (see below) | ✓ | Standalone; `multizone_supported: true`; fw cast_20240607; oem delay 57600 |
| Living Room Wiim (WiiM Ultra) | .51 | upnp (linkplay) | ✓ advertises | Group participation unverified |
| Office Wiim (WiiM Ultra) | .58 | upnp (linkplay) | ✓ advertises | Group participation unverified |
| Julia's Room speaker (Audio Pro Addon C10 MkII) | .80 | upnp (linkplay) | ✓ advertises | Group participation unverified; **C10 confirmed Linkplay-based** (`vendorProtocol: linkplay`, manufacturer "Audio Pro AB") |
| Z30 PRO | .53 | upnp | ✗ | n/a |
| Tacet Desktop | .71 | openhome | ✗ | n/a |
| Xbox One | — | browser player | ✗ | n/a |

### Findings

1. **Group consumption already works end-to-end.** "Downstairs" is discovered
   as a normal cast zone (`cast:FA9FFC78-…`, host .55:32066) and the existing
   `CastRenderer` connects to whatever host:port mDNS yields — no special
   group code exists or is needed for playback.
2. **Leader zone instability — FIXED 2026-12-05.** oxicast discovery
   deduped by bare IP (`seen.insert(ip)`), but a group shares the leader's
   IP: on .55 and .104 the individual entry and the group entry raced, and
   only one survived each sweep (Kitchen Display's zone was removed six
   times in 40 minutes). Fix: `src/cast/discovery.rs` browses
   `_googlecast._tcp` directly (mdns-sd, already a dependency) and dedupes
   by service instance name, which is unique per device and per group.
   Verified live: all 8 cast zones coexist, both entries per leader IP
   stable across sweeps. oxicast's `discovery` feature dropped from Cargo.toml.
3. **Slow-responding Cast devices are missed.** The Q990F resolves with a
   15 s oxicast scan but not with the server's 2 s (`/zones/discover`) or 3 s
   (monitor sweep) windows. Improvement candidate: longer window or a
   persistent `oxicast::discovery::discover()` stream in the monitor.
4. **WiiM and C10 have Cast built-in** (they advertise `_googlecast._tcp`),
   but tacet only registers their UPnP side — `CastMonitor` deliberately
   skips cast devices whose host is a UPnP host. Whether they can join Google
   Home speaker groups is unverified (Google's official list names Google
   devices and Pixel Tablets; guides claim cross-brand Chromecast-built-in
   speakers can be added ad hoc). The idle C10 is available to test.
5. **The "Downstairs" group appears stale.** Kitchen Display leads it, but no
   device on the network reports membership (`groups: []` everywhere else).
   Possibly members were removed or are offline. Ask: what was it for?
6. **eureka_info multizone works token-free** on Google devices and the
   Q990F (`groups`, `dynamic_groups`, `audio_output_delay*`,
   `max_static_groups`) — a ready-made source for group membership display.
7. **C10 is Audio Pro (Linkplay)** — resolves open question #4 in
   `multi-room-research.md`. It is Linkplay-groupable *and* Cast-capable.

## 3. Implications for tacet's first target

- **Model**: Cast groups are consumed outputs. They already appear in the
  device list; the work is making them reliable and visible, not building
  group creation.
- **Grouping flow**: per the product decision, grouping is anchored on the
  currently playing speaker. For Cast this means: when the active speaker is
  part of a group, playing to the group is the grouped experience; a
  standalone Cast speaker has nothing to group *into* from tacet (membership
  is Google Home's). The multi-select "Play together" flow belongs to
  Linkplay/Songcast, where tacet orchestrates.
- **Membership display**: `eureka_info` multizone (token-free) can back a
  "members" view for groups; note it reflects Home-app state and changes
  under us.
- **Fixes needed alongside the UX**:
  a. oxicast IP-dedupe race → leader zone flapping (finding 2).
  b. Discovery window → Q990F-class devices missed (finding 3).
  c. Zones API exposes no group membership (finding 6 is the raw data).
  d. Group volume semantics decision: per-member (Google's model) vs a single
     zone volume fanned out to members — needs a hardware test first.
- **Honest labeling**: a Cast group row is a Cast group; membership changes
  happen in the Google Home app. No grouping affordance is offered for
  standalone Cast speakers beyond "play to this speaker".

## 4. Test session results (2026-12-05, "Tacet Test" = Master Bathroom + Upstairs)

Group created in the Google Home app; leader elected: Upstairs speaker (.104),
`cast_port: 32220`. Tested through the tacet API against the live group.

| Test | Result |
|---|---|
| Discovery | ✅ Group zone registered (`cast:<group-uuid>` @ leader:32220); coexists with leader's individual entry; stable across sweeps after the dedupe fix |
| Playback 44.1/16 | ✅ Plays, position advances |
| Playback 96/24 (ceiling) | ✅ Plays at `original` quality — passthrough, no transcode. (>96 kHz PCM untested: library has none; DSD decodes to 24/88.2 anyway.) |
| Transport | ✅ Pause / seek / resume all work on the group channel |
| Volume | ✅ `SET_VOLUME` on the group accepted (39 → 70); **both** speakers changed (user-confirmed). Per-member independent levels remain a Home-app feature |
| Sync | ✅ Both speakers played together, no echo/drift (user-confirmed) |
| Leader loss | ⚠️ **Playback stops.** Unplugging the leader stopped the member after 5–10 s (buffer exhaustion). No seamless failover, no auto-resume on the new leader — inherent to Cast groups, not a tacet bug |
| Group identity across leader loss | ✅ UUID stable; mDNS instance gained a `-1` suffix and the host moved to the surviving member during the outage; returning leader re-took the group; tacet's zone ID (from the `id` TXT) stayed stable and the zone location auto-updated |
| Recovery | ✅ After the leader returned, ordinary play resumed the group |
| Dissolve | pending (Home app) |
| C10 group participation | pending (optional, finding 4) |

**Product takeaway**: Cast groups are fragile to leader loss — the group
*entity* survives (same UUID, membership intact) but playback stops and must
be restarted. UX should treat a stopped group as a stopped zone, not as an
error state.

## Sources

- Google Nest Help — "Create and manage speaker groups in the Google Home app"
  (creation phone/tablet-only; ad-hoc add/remove via mini-player; fw ≥ 3.73):
  https://support.google.com/googlehome/answer/7174267
- Google Cast Help — "How to change the volume of an audio group" (per-member
  volume): https://support.google.com/chromecast/answer/6328714
- Google Cast Help — "How to correct group playback delay" (per-device group
  delay correction; 0–40 ms typical): https://support.google.com/chromecast/answer/6318642
- Stack Overflow — Cast team: "There isn't an API for developers to create
  cast groups": https://stackoverflow.com/questions/54167334/
- pychromecast issue #432 (no ad-hoc group creation; multizone controller is
  tracking-only) and issue #377 (group UUID stable across handover, new mDNS
  entries): https://github.com/home-assistant-libs/pychromecast/issues/432
- GHLocalApi (local API surface; no group endpoints; eureka_info token-free):
  https://rithvikvibhu.github.io/GHLocalApi/
- rleroi/cast-dial-notes (mDNS TXT keys + ca bit decode verified against
  Play services, Oct 2026): https://github.com/rleroi/cast-dial-notes
- Music Assistant — Google Cast player docs (groups ≤ 96 kHz; single players
  to 24/192; group playback support): https://www.music-assistant.io/player-support/google-cast/
- Roon — Chromecast devices (groups via Home app appear as additional zones;
  grouping only inside the Home app): https://help.roonlabs.com/portal/en/kb/articles/chromecast
- audiosync CAST_SPEC (group session mechanics; open gaps incl. SET_VOLUME
  semantics): https://github.com/yassersutojoyo/audiosync/blob/main/docs/CAST_SPEC.md
- ZigBee-Matter-Manager speaker_sync.md (independent Cast sessions do not
  sync; group creation is Home-app-only):
  https://github.com/oneofthemany/ZigBee-Matter-Manager/blob/main/docs/speaker_sync.md
- Google Cast Supported Media (FLAC ≤ 96 kHz/24-bit):
  https://developers.google.com/cast/docs/media

Verified 2026-12-05 (test session above): group playback end-to-end, sync,
group-level SET_VOLUME affecting all members, 96/24 passthrough, leader-loss
behavior, zone stability after the discovery fix.

Unverified / flagged: per-member independent volume levels (Home-app side);
>96 kHz PCM inside groups (no such library content); whether WiiM/C10/Q990F
can join Google Home groups; "Downstairs" membership; units of
`audio_output_delay_oem`.