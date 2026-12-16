# Device Management: Hide, Private, Rename & Reicon

Three related capabilities for the device list, plus the naming fix that ties
them together. All three are per-device settings that must **persist across
restarts** and be **owned by the server**, so every controller sees the same
truth.

1. **Hide** — remove devices you never want to see (printers, TVs, stray
   renderers).
2. **Private** — local players (browser / desktop) that only *this machine* may
   control, not other machines on the LAN.
3. **Rename / Re-icon** — a meaningful name for every device (hostname where we
   can get one) and the ability to override the name and icon of any device.

---

## 1. Guiding Principles

1. **Server-owned, absolute state.** The name, icon, hidden and private flags
   live on the server and are identical for every viewer. "This device" is a
   client-side *badge*, never the name.
2. **Key on the physical device, not the zone.** A WiiM appears as up to three
   zone ids (`{udn}`, `openhome:{udn}`, `linkplay:{udn}`) and dedup swaps which
   is live. Settings keyed on zone id would vanish on that swap. Key on a stable
   **device identity** instead (§3).
3. **Override wins over derivation, always.** One precedence rule, applied in the
   snapshot builder, not scattered across clients.
4. **Small, additive.** New table + a couple of columns surfaced into the existing
   zone snapshot. No change to discovery or transport logic.

---

## 2. Storage: a dedicated table (not `app_prefs`)

Per-device records with typed fields → a real table, not a KV blob. Partial
`UPDATE` per toggle, enumerable, clean column migrations.

```sql
-- migration: device_settings
CREATE TABLE IF NOT EXISTS device_settings (
    id            TEXT PRIMARY KEY,  -- stable device identity (§3)
    hidden        INTEGER NOT NULL DEFAULT 0,
    private       INTEGER NOT NULL DEFAULT 0,
    name          TEXT,              -- user override; NULL = use derived
    icon          TEXT,              -- user override from a fixed set; NULL = derived
    audio_quality TEXT,              -- per-device preferred quality; NULL = default
    last_seen     INTEGER NOT NULL DEFAULT 0,
    updated_at    INTEGER NOT NULL DEFAULT 0
);
```

The Manager loads this once at startup into a map keyed by `id`, and updates it
on `PATCH`. Two existing `app_prefs` entries fold in here: `zone_qualities`
(becomes `audio_quality`, now keyed by device identity — see §6b) and,
later, `manual_renderers` (out of scope for now).

> **Why quality belongs here:** per-device preferred quality is stored today in
> the `zone_qualities` map **keyed by zone id**. So it suffers the same bug as
> §2/§3 — when a WiiM's live zone flips `{udn}` → `openhome:{udn}`, its saved
> quality doesn't follow and silently resets. Moving it to `device_settings`
> keyed on device identity fixes that. The *global account ceiling*
> (`qobuz_max_quality`) is unrelated and stays in `app_prefs`.

---

## 3. Device identity (the key)

`device_settings.id` = the **stable physical identity**, computed once per device
at registration/discovery and reused:

| Kind | Identity | Why it's stable |
|---|---|---|
| Player (browser/desktop) | client `playerId` | persisted in localStorage; survives IP churn + rename |
| UPnP / OpenHome / Linkplay | base **UDN** (strip `openhome:` / `linkplay:` prefix) | same value across all zone-projections of one device |
| Chromecast | cast **id** | stable mDNS instance id |

Reuse `same_physical_device()` (§ our dedup work) as the single source of "is
this the same box". Hide / private / name / icon all attach to this id, so they
survive protocol-projection swaps and reboots.

---

## 4. Hide

- **Hard, not cosmetic:** hidden devices are dropped from `list_zones` /
  snapshots **and** control routes reject them (404). `POST /zones/connect`
  sits outside the router guard (the device id only exists after the
  connection attempt), so its handler applies the same rule: a non-host peer
  connecting a hidden device gets 404, never a snapshot. If it can still be
  addressed, it isn't really hidden.
- **Events are gated too:** the SSE stream drops every per-zone event whose zone
  resolves to a hidden device (the initial snapshot and `zones.updated` already
  use the filtered `list_zones`). Otherwise a hidden-but-still-playing device
  would leak its now-playing / volume / queue metadata to subscribers.
- Discovery still runs (cheap, so it reappears if unhidden) but the zone is
  filtered at the snapshot boundary and gated at the control boundary by
  `device_settings(id).hidden`.
- **Recovery is LAN-visible:** since hidden devices vanish from every listing, a
  device could otherwise never be un-hidden from the UI. `GET
  /api/v1/devices/hidden` returns the hidden rows **to every peer** — hiding is
  LAN-writable (§5), so hidden devices are no longer a secret worth withholding,
  and any viewer must be able to unhide what it sees. The settings panel
  surfaces them with an **Unhide** action. (Hidden *private* devices are the
  exception: private devices are host-managed (§5), so those rows are withheld
  from non-host viewers entirely — hiding a private device removes it from
  every remote view, and only the host can unhide it.)

## 5. Private

- **What it means:** control of a private zone is accepted **only from the host
  machine**. Read/visibility unchanged — others still see it but can't command it.
- **Opt-in:** `private` defaults to **off** for discovered players
  (Chromecast/UPnP/Linkplay) — they work as endpoints out of the box; the user
  turns it on per device. Browser players are the exception: they seed
  `private=true` on first registration (a tab's zone belongs to one browser
  session, not the shared room), so a browser can only opt **out**.
- **Why it's feasible now:** `ConnectInfo<SocketAddr>` gives the peer address.
  If a zone's device is `private` and the control source isn't the host → **403**.
  This is enforced at a single router chokepoint (`zone_visibility_guard`) that
  percent-decodes the path id to match the handler, **plus** on the transfer
  endpoint, whose target zone arrives in the **body** (so it can't be caught by a
  path-segment guard) — transferring *into* a hidden/private target is 404/403.
- **Host means host, not "looks local":** a same-host reverse proxy
  (`tailscale serve`, nginx, Caddy) always connects to the backend from
  127.0.0.1, so raw loopback would wrongly treat its remote clients as local.
  The `peer_is_local` test therefore fails closed: a loopback peer carrying
  `X-Forwarded-For` / `Forwarded` is treated as **remote**.
- **The flags protect themselves — except `hidden`:** if any LAN peer could flip
  `private` off, they could simply un-private a device and then control it, so
  changing `private` via `PATCH /api/v1/devices/{id}` is restricted to the host
  (`peer_is_local`), 403 otherwise — a patch bundling `private` with any other
  field is rejected whole. This is what makes `private` an actual boundary
  rather than a hint for honest clients. `hidden` is **not** a control boundary
  for ordinary devices — it is a shared, recoverable visibility toggle: while
  hidden, the device leaves the listings and rejects control for **everyone**
  (host included) until unhidden, but hiding never changes who may command it
  once visible — a non-private device is LAN-controllable regardless. So
  hide/unhide is LAN-writable list hygiene: any peer can hide a speaker it
  doesn't want to see, and unhide it from the recovery list. A **private** device is the
  exception: it is host-managed end to end, so a remote peer may not toggle its
  visibility either — hiding it would deny control even to the host, which
  would undermine what `private` protects. Name/icon/quality stay LAN-writable
  too (no security meaning). A remote peer may PATCH a hidden (non-private)
  device only when `hidden` is the sole field, and any remote patch that sets
  `hidden` must carry no other field even while the device is still visible —
  hiding is always a pure toggle — so it still cannot mutate or probe a
  hidden device's other settings.
- **Caveat (accept for v1):** strict host-only also blocks your *own* phone/
  laptop from commanding that desktop player over Tailscale. That's
  correct per "same machine." A later "owner identity" concept could relax it;
  no such concept exists today (tacet is single-user LAN-trust — CORS/CSRF only).
  Hiding is unaffected: it works from any viewer.

## 6. Naming (the actual network-ugly part)

What the network sees today is the **registered** name: `"Tacet Desktop"`
(collides across installs) or `"Mac Chrome"` (names the *app*, not the box).
`"This Computer/Browser"` is already client-local and stays a badge.

**Effective name** (server, precedence top-down):

1. `device_settings.name` (user override)
2. **Desktop:** OS hostname — new Tauri `hostname()` command (none exists; it's
   hardcoded today)
3. **Browser/players:** reverse-DNS of the registration peer-IP (router DHCP PTR,
   e.g. `kitchen-tv.local`) — *best effort*, often empty
4. **Fallback:** UA-derived (`"Mac Chrome"`) + short stable suffix so two
   browsers stay distinct
5. **Last resort:** zone id

Same idea for the icon: a **fixed picker drawn from the web icon lib** (no
uploads), server-derived default (move `PROTOCOL_ICON` logic from web → server),
overridable via `device_settings.icon`.

Client: show the effective name; append a **"This device"** chip only when
`zoneId === myPlayerId`.

---

## 6b. Quality

Per-device preferred quality moves from the `zone_qualities` app_pref into
`device_settings.audio_quality`, keyed by device identity (§3) so it survives
protocol-projection swaps. The panel edits **preferred** quality (`audioQuality`);
`activeQuality` stays runtime-only, never persisted. `set_audio_quality` and
startup restore resolve through the device id instead of zone id. The global
`qobuz_max_quality` ceiling is untouched.

---

## 7. API

- Surface on the existing zone snapshot: the **effective** `name`/`icon`
  (post-override), the `hidden`/`private` booleans, the raw `id` used as the
  settings key (`deviceIdentity`), and the **raw** `nameOverride`/`iconOverride`
  (null when there is none). The raw overrides let the panel seed from what the
  user actually set — seeding from the *effective* value would pin a derived
  name/icon as a permanent override on any unrelated save.
- `PATCH /api/v1/devices/{id}` — body `{ hidden?, private?, name?, icon?,
  audioQuality? }`; **omitted = leave, `null` = clear** (name/icon/quality).
  Upserts one `device_settings` row. Emit `zones.updated` so open sessions
  refresh (always, even when quality is bundled with a rename). A changed
  `audioQuality` is applied to every live projection of the device immediately
  (matching the picker) — but only to zones the requesting peer could control
  directly: hidden targets are skipped and private targets only from the host,
  so the device endpoint cannot drive a private/hidden device's live state
  around the zone-route gate.
  `hidden` is LAN-writable (§5); `private` is host-only (403 to remote peers).
- `GET /api/v1/devices/hidden` — recovery list of hidden devices, readable by
  every peer (§4).

---

## 7b. Settings panel (unified UX)

One **"Edit device"** panel per device (opened from the row's pencil button),
holding name, icon, private and quality. Hiding is **not** in the panel: it's a
direct row action (an eye-off button next to the pencil) so a device can be
hidden — or unhidden from the recovery list — without opening anything. The
panel and the row actions are the two writers of `PATCH
/api/v1/devices/{id}`. Reuses the existing Settings section styling.

---

## 8. Build order

1. **`device_settings` table + identity resolution + load/cache in Manager.**
   Foundation; unblocks everything.
2. **Hide** — simplest; proves identity keying and the snapshot/control gates.
3. **Rename + re-icon + quality** — read-mostly, low risk; add Tauri
   `hostname()` + registration reverse-DNS; server-side name precedence; move
   quality to device identity; client badge + fixed icon picker + the panel.
4. **Private** — do last, carefully; it's the app's first access control,
   enforce via `ConnectInfo` on the control routes.

---

## Decisions (settled)

- **Private: opt-in**, default off for discovered players; browser players seed
  private by default (one browser profile = one row) and must opt out.
- **Icon: fixed picker** from the web icon lib (no uploads/custom assets).
- **Rename/private/quality: one "Edit device" panel**; hide/unhide is a direct
  list action (row eye-off button + recovery-list Unhide), not panel-only.
- **Quality: moves into `device_settings`** keyed by device identity (also fixes
  the zone-id keying bug); global `qobuz_max_quality` stays in `app_prefs`.
- **Icon picker set:** `speaker / tv / desktop / laptop / phone / cast / home /
  wifi` (from the web icon lib).
- **Legacy `zone_qualities`: start fresh** — no backfill; the old app_pref is
  ignored on startup and quality re-persists to `device_settings` on next set.
