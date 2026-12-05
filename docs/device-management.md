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
  snapshots **and** control routes reject them (404). If it can still be
  addressed, it isn't really hidden.
- **Events are gated too:** the SSE stream drops every per-zone event whose zone
  resolves to a hidden device (the initial snapshot and `zones.updated` already
  use the filtered `list_zones`). Otherwise a hidden-but-still-playing device
  would leak its now-playing / volume / queue metadata to subscribers.
- Discovery still runs (cheap, so it reappears if unhidden) but the zone is
  filtered at the snapshot boundary and gated at the control boundary by
  `device_settings(id).hidden`.
- **Recovery is host-only:** since hidden devices vanish from every listing, a
  device could otherwise never be un-hidden from the UI. `GET
  /api/v1/devices/hidden` returns the hidden rows **only to a loopback peer**
  (403 otherwise, so it never confirms existence to remote clients); the
  settings panel surfaces them with an **Unhide** action.

## 5. Private

- **What it means:** control of a private zone is accepted **only from the host
  machine**. Read/visibility unchanged — others still see it but can't command it.
- **Opt-in:** `private` defaults to **off** — every device just works as an
  endpoint out of the box; the user turns it on per local player.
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
- **The flags protect themselves:** if any LAN peer could flip `private`/`hidden`
  off, they could simply un-private a device and then control it — so changing
  those two fields via `PATCH /api/v1/devices/{id}` is also restricted to the
  host (`peer_is_local`), 403 otherwise. Name/icon/quality stay LAN-writable (no
  security meaning). This is what makes `private` an actual boundary rather than
  a hint for honest clients.
- **Caveat (accept for v1):** strict host-only also blocks your *own* phone/
  laptop from managing or commanding that desktop player over Tailscale. That's
  correct per "same machine." A later "owner identity" concept could relax it;
  no such concept exists today (tacet is single-user LAN-trust — CORS/CSRF only).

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
  `hidden`/`private` are host-only (403 to remote peers, §5).
- `GET /api/v1/devices/hidden` — host-only recovery list of hidden devices (§4).

---

## 7b. Settings panel (unified UX)

One **"Edit device"** panel per device (opened from the row's kebab/gear),
holding all five together — name, icon, hide, private, quality. This is the
single place `PATCH /api/v1/devices/{id}` is written from. Reuses the existing
Settings section styling; not inline row editing.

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

- **Private: opt-in**, default off — devices work as endpoints until the user
  marks a local player private.
- **Icon: fixed picker** from the web icon lib (no uploads/custom assets).
- **Rename/hide/private/quality: one "Edit device" panel**, not inline editing.
- **Quality: moves into `device_settings`** keyed by device identity (also fixes
  the zone-id keying bug); global `qobuz_max_quality` stays in `app_prefs`.
- **Icon picker set:** `speaker / tv / desktop / laptop / phone / cast / home /
  wifi` (from the web icon lib).
- **Legacy `zone_qualities`: start fresh** — no backfill; the old app_pref is
  ignored on startup and quality re-persists to `device_settings` on next set.
