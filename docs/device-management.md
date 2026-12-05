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
- Discovery still runs (cheap, so it reappears if unhidden) but the zone is
  filtered at the snapshot boundary and gated at the control boundary by
  `device_settings(id).hidden`.

## 5. Private

- **What it means:** control of a private zone is accepted **only from loopback**
  (the machine running the server). Read/visibility unchanged — others still see
  it but can't command it.
- **Opt-in:** `private` defaults to **off** — every device just works as an
  endpoint out of the box; the user turns it on per local player.
- **Why it's feasible now:** we just wired `ConnectInfo<SocketAddr>`. The control
  routes read the request's source IP; if the target zone's device is `private`
  and the source isn't loopback → **403**.
- **Caveat (accept for v1):** strict loopback also blocks your *own* phone/
  laptop reaching that desktop player over Tailscale. That's correct per
  "same machine," but document it. A later "owner identity" concept could relax
  it; no such concept exists today (tacet is single-user LAN-trust — only
  CORS/CSRF middleware, no per-zone auth).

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

- Surface on the existing zone snapshot: add the **effective** `name`/`icon`
  (post-override), the `hidden`/`private` booleans, and the raw `id` used as the
  settings key. None of these exist today — this is new snapshot state.
- `PATCH /api/v1/devices/{id}` — body `{ hidden?, private?, name?, icon?,
  audioQuality? }`, upserts one `device_settings` row. Emit `zones.updated` so
  open sessions refresh.
- No new GET needed (the snapshot carries it); no new discovery plumbing.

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
