import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { expect, onTestFinished, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { selectTacetClient, tacetClient, TacetClient } from "@/api/client";
import type { Album, MixSummary, QueueSource, Track, ZoneSnapshot } from "@/api/types";
import type { AudioLike } from "@/player/browserPlayer";
import { App } from "@/App";
import { saveArea } from "@/lib/radio/location";
import { saveZoneId } from "@/hooks/useTacet";
import { sectionFromPathname } from "@/routes";
import "@/styles/global.css";

export const track = (title: string, overrides: Partial<Track> = {}): Track => ({
  id: `local:${title}`, source: "local", title, artist: "Test Artist", album: "Suite",
  albumId: "local:suite", durationSec: 120, mime: "audio/flac", ext: ".flac",
  ...overrides,
});
export const album = (overrides: Partial<Album> = {}): Album => ({
  id: "local:suite", source: "local", title: "Suite", artist: "Test Artist", trackCount: 2,
  year: 2024, ...overrides,
});
export const mix = (overrides: Partial<MixSummary> = {}): MixSummary => ({
  id: "daily:2026-01-01:1", source: "daily", mixNumber: 1, artistName: "Test Artist", ...overrides,
});
export const zone = (overrides: Partial<ZoneSnapshot> = {}): ZoneSnapshot => ({
  zoneId: "player:test", revision: 1, state: "stopped", positionSec: 0, positionUpdatedAt: "",
  durationSec: 120, volume: 50, muted: false, currentIndex: -1, queue: [], gaplessArmed: false,
  eventsActive: false, shuffle: false, repeat: "off",
  renderer: { id: "player:test", kind: "player", name: "This Browser", location: "", host: "", hasVolume: true,
    supportsSetNext: false, supportsSeek: true, supportsEvents: true, sinkProtocols: [] },
  ...overrides,
});

// Only fake the event stream: the browser player's audio engine and HTTP client
// below are real. No media is fetched or played by these tests.
class FakeEventSource {
  static streams: FakeEventSource[] = [];
  static all: FakeEventSource[] = [];
  listeners = new Map<string, Set<(event: MessageEvent) => void>>();
  onopen: (() => unknown) | null = null;
  onerror: (() => unknown) | null = null;
  closed = false;

  constructor(readonly url: string) {
    FakeEventSource.all.push(this);
    FakeEventSource.streams.push(this);
    // The server immediately acknowledges a fresh event stream; player command
    // streams need this "connected" frame before the app considers itself live.
    if (url.includes("/commands")) {
      const zoneId = decodeURIComponent(url.match(/\/players\/([^/]+)\/commands/)?.[1] ?? "player:test");
      queueMicrotask(() => this.emit("connected", { zoneId, streamId: 1 }));
    }
  }
  addEventListener(name: string, fn: (event: MessageEvent) => void) {
    const handlers = this.listeners.get(name) ?? new Set();
    handlers.add(fn);
    this.listeners.set(name, handlers);
  }
  close() { this.closed = true; }
  emit(name: string, data: unknown) {
    if (this.closed) throw new Error("Closed event stream received an event");
    const event = new MessageEvent(name, { data: JSON.stringify(data) });
    for (const fn of this.listeners.get(name) ?? []) fn(event);
  }
  open() { this.onopen?.(); }
}

interface FixtureOptions {
  legacyHistory?: boolean;
  zone?: ZoneSnapshot;
  zones?: ZoneSnapshot[];
  /** Zone id the browser player registration should map to (defaults to the fixture zone). */
  playerZoneId?: string;
}

/** Mount the real app and API client against one explicit in-memory server.
 *  Every unexpected API request fails the test rather than reaching a server. */
export async function mountApp(path = "/", options: FixtureOptions = {}) {
  const tracks = [track("Overture"), track("Finale")];
  const suite = album({ tracks });
  const dailyMix = mix();
  const playlist = {
    id: "local:list", name: "Evening listening", source: "local", isReadOnly: false,
    trackCount: tracks.length, durationSec: 240, mosaicArtworkUrls: [],
    createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z",
    items: tracks.map((item, position) => ({ track: item, trackId: item.id, id: String(position),
      position, available: true, addedAt: "2026-01-01T00:00:00Z" })),
  };
  const playlists = [playlist];
  let createdCount = 1;
  const settings = { streamMode: "relay", qobuzMaxQuality: "flac_24_192", transcodeAvailable: true,
    libraryWatchEnabled: true, libraryScanIntervalMin: 60 };
  const qobuz = { configured: false, authenticated: false, maxFormatId: 8, maxQuality: "flac_24_192" };
  const library = { configured: true, scanning: false, tracks: 2, albums: 1, localTracks: 2, localAlbums: 1,
    remoteTracks: 0, remoteAlbums: 0, etag: "fixture-v1" };
  const radioStation = { id: "rb-jazz", name: "Test Jazz", countryCode: "US", region: "", genres: ["Jazz"],
    languages: ["english"], aliases: [] };
  const radioLibrary: { stations: typeof radioStation[]; favorites: string[]; recent: string[] } =
    { stations: [radioStation], favorites: [], recent: [] };
  const initialZone = options.zone ?? zone();
  let recentlyPlayed = [suite];
  let activeZone = initialZone;
  let revision = initialZone.revision;
  let connectedZone = activeZone;
  // Device-list fixture: every known zone stays in `fixtureZones`; hidden device
  // ids are filtered out of the visible list (mirroring the server's visibility
  // filtering), and hide/unhide patches re-emit zones.updated. Without explicit
  // fixture zones the live player zone is the only entry.
  let fixtureZones: ZoneSnapshot[] | null = options.zones ? options.zones.map((z) => ({ ...z })) : null;
  const deviceKey = (z: ZoneSnapshot) => z.deviceIdentity ?? z.zoneId;
  const hiddenDeviceIds = new Set<string>();
  const hiddenDevices: Array<{ id: string; name: string | null; displayName: string; hidden: boolean; private: boolean }> = [];
  const currentZones = () => (fixtureZones ?? [connectedZone]).filter((z) => !hiddenDeviceIds.has(deviceKey(z)));
  const requests: Array<{ method: string; path: string; body?: unknown }> = [];
  let failNextRequest: ((body: unknown) => unknown) | null = null;
  const response = (body: unknown, status = 200) => new Response(JSON.stringify(body), {
    status, headers: { "Content-Type": "application/json" },
  });

  const fetchImpl: typeof fetch = async (input, init = {}) => {
    const url = new URL(String(input));
    if (url.origin !== window.location.origin || !url.pathname.startsWith("/api/")) {
      throw new Error(`Unexpected external request: ${url}`);
    }
    const method = (init.method ?? "GET").toUpperCase();
    const path = url.pathname;
    const body = typeof init.body === "string" ? JSON.parse(init.body) : undefined;
    requests.push({ method, path, body });
    // Zone-scoped routes accept either the active or connected zone id instead of
    // hardcoding one, so fixture overrides ({ zone, zones, playerZoneId }) work.
    const zoneMatch = /^\/api\/v1\/zones\/([^/]+)\/(.+)$/.exec(path);
    const zoneSuffix = zoneMatch &&
      (decodeURIComponent(zoneMatch[1]) === activeZone.zoneId ||
       decodeURIComponent(zoneMatch[1]) === connectedZone.zoneId)
      ? `/${zoneMatch[2]}` : null;
    if (failNextRequest) {
      const failure = failNextRequest;
      failNextRequest = null;
      return response(failure(body), 503);
    }
    if (method === "GET" && path === "/api/v1/zones") return response({ zones: currentZones() });
    if (method === "GET" && path === "/api/v1/zones/connect") return response({ savedRenderers: [] });
    if (method === "GET" && path === "/api/v1/devices/hidden") return response(hiddenDevices);
    if (method === "PATCH" && /^\/api\/v1\/devices\/[^/]+$/.test(path)) {
      const id = decodeURIComponent(path.slice("/api/v1/devices/".length));
      const all = fixtureZones ?? [connectedZone];
      const target = id === "hidden" ? undefined : all.find((z) => deviceKey(z) === id);
      if (!target) throw new Error(`Unknown device ${id}`);
      if (body.hidden === true) {
        hiddenDeviceIds.add(id);
        hiddenDevices.push({
          id,
          name: target.nameOverride ?? null,
          displayName: target.nameOverride ?? target.renderer.name ?? id,
          hidden: true,
          private: target.private ?? false,
        });
      } else if (body.hidden === false) {
        if (!hiddenDeviceIds.delete(id)) throw new Error(`Device ${id} is not hidden`);
        const at = hiddenDevices.findIndex((d) => d.id === id);
        if (at >= 0) hiddenDevices.splice(at, 1);
      } else {
        throw new Error(`Unhandled device patch ${JSON.stringify(body)}`);
      }
      // The real server re-emits the visibility-filtered zone list after a flag change.
      stream().emit("zones.updated", { zones: currentZones() });
      return response({
        id,
        hidden: body.hidden === true,
        private: target.private ?? false,
        name: target.nameOverride ?? null,
        lastSeen: 0,
        updatedAt: 0,
      });
    }
    if (method === "GET" && path === "/api/v1/info") return response({ name: "Test server", version: "test",
      apiVersion: 1, capabilities: { localLibrary: true, qobuz: true, gena: false } });
    if (method === "GET" && path === "/api/v1/settings") return response(settings);
    if (method === "GET" && path === "/api/v1/home") {
      if (options.legacyHistory) return response({ error: { code: "NOT_FOUND", message: "endpoint not found", retryable: false } }, 404);
      return response({ libraryEmpty: false, sections: [
        { id: "recently-played", title: "Recently Played", kind: "albums", path: "/api/v1/library/recently-played?limit=24" },
        { id: "recently-added", title: "Recently Added", kind: "albums", path: "/api/v1/library/albums?sort=added&groupVersions=true&limit=24" },
        { id: "daily-picks", title: "Daily picks", kind: "albums", path: "/api/v1/daily-picks?limit=24" },
        { id: "mixes", title: "Today's mixes", kind: "mixes", path: "/api/v1/mixes" },
      ] });
    }
    if (method === "GET" && path === "/api/v1/library/status") return response(library);
    if (method === "GET" && path === "/api/v1/library/artists") return response({
      items: [{ name: "Test Artist", albumCount: 1, trackCount: 2, providers: ["local"] }], total: 1, limit: 100, offset: 0,
    });
    if (method === "GET" && path === "/api/v1/library/albums") return response({
      items: [suite], total: 1, limit: url.searchParams.get("limit") ? Number(url.searchParams.get("limit")) : 200, offset: 0,
    });
    if (method === "GET" && path === "/api/v1/library/tracks") return response({ items: tracks, total: 2, limit: 100, offset: 0 });
    if (method === "GET" && path === "/api/v1/library/genres") return response({ items: [{ name: "Jazz", trackCount: 2 }] });
    if (method === "GET" && path === "/api/v1/library/recently-played") {
      if (options.legacyHistory) return response({ error: { code: "NOT_FOUND", message: "endpoint not found", retryable: false } }, 404);
      return response({ items: recentlyPlayed });
    }
    if (method === "GET" && path === "/api/v1/search") return response({
      library: { query: url.searchParams.get("q"), artists: [], albums: [suite], tracks, playlists: [playlist] }, remote: null,
    });
    if (method === "GET" && path === "/api/v1/library/enrichment") return response({
      enabled: false, running: false, totalAlbums: 1, matchedAlbums: 1, partialAlbums: 0, unmatchedAlbums: 0, failedAlbums: 0, pendingAlbums: 0,
    });
    if (method === "GET" && path === "/api/v1/daily-picks") return response({ date: "2026-01-01", items: [suite], signals: [] });
    if (method === "GET" && path === "/api/v1/mixes") return response({ date: "2026-01-01", mixes: [dailyMix] });
    if (method === "GET" && path === "/api/v1/mixes/daily%3A2026-01-01%3A1") return response({ ...dailyMix, tracks });
    if (method === "GET" && path === "/api/v1/library/albums/local%3Asuite") return response(suite);
    if (method === "POST" && /^\/api\/v1\/library\/albums\/[^/]+\/primary$/.test(path)) return response(suite);
    if (method === "GET" && path === "/api/v1/playlists") return response({ playlists, total: playlists.length });
    if (method === "POST" && path === "/api/v1/playlists") {
      const created = {
        ...playlist,
        id: `local:list-${createdCount++}`,
        name: body.name,
        items: (body.tracks as Array<{ trackId: string; title: string; artist: string; album: string; albumId: string; durationSec: number }>)
          .map((item, position) => {
            const existing = tracks.find(t => t.id === item.trackId);
            const track: Track = existing ?? { id: item.trackId, source: "local", title: item.title,
              artist: item.artist ?? "", album: item.album ?? "", albumId: item.albumId,
              durationSec: item.durationSec ?? 0, mime: "audio/flac", ext: ".flac" };
            return { track, trackId: item.trackId, id: String(position), position, available: true,
              addedAt: "2026-01-01T00:00:00Z" };
          }),
      };
      created.trackCount = created.items.length;
      created.durationSec = created.items.reduce((sum, item) => sum + item.track.durationSec, 0);
      playlists.push(created);
      return response(created);
    }
    if (method === "GET" && /^\/api\/v1\/playlists\/[^/]+$/.test(path)) {
      // GET playlist detail
      const found = playlists.find(p => p.id === decodeURIComponent(path.slice("/api/v1/playlists/".length)));
      return found ? response(found) : response({ code: "NOT_FOUND", message: "Playlist not found" }, 404);
    }
    if (method === "POST" && path === "/api/v1/qobuz/login") return response(qobuz);
    if (method === "GET" && path === "/api/v1/qobuz/status") return response(qobuz);
    if (method === "GET" && path === "/api/v1/qobuz/discover") return response({ shelves: [], genres: [] });
    if (method === "GET" && path === "/api/v1/radio/home") return response({ stationCount: 1, featured: [], world: [],
      collections: [], filters: { genres: ["Jazz"], countries: ["US"], languages: ["english"] }, popularGenres: ["Jazz"] });
    if (method === "GET" && path === "/api/v1/radio/library") return response(radioLibrary);
    if (method === "PUT" && path === "/api/v1/radio/favorites/rb-jazz") {
      radioLibrary.favorites = [...radioLibrary.favorites, radioStation.id];
      return response(radioLibrary);
    }
    if (method === "POST" && path === "/api/v1/players") {
      // The app's browser player becomes the fixture's active zone, whatever
      // player id the hook generated for this tab. An empty token keeps the
      // command stream on the injected EventSource (no fetch-based stream).
      const zoneId = options.playerZoneId ?? initialZone.zoneId;
      connectedZone = { ...connectedZone, zoneId, renderer: { ...connectedZone.renderer, id: zoneId } };
      return response({
        zoneId, token: "", streamId: 1,
        renderer: connectedZone.renderer,
      });
    }
    if (method === "POST" && /^\/api\/v1\/zones\/[^/]+\/transport\/(play|pause)$/.test(path)) {
      const playing = url.pathname.endsWith("/play");
      activeZone = { ...activeZone, state: playing ? "playing" : "paused" };
      stream().emit("zone.playback", { zoneId: activeZone.zoneId, revision: activeZone.revision,
        state: activeZone.state, positionSec: activeZone.positionSec, positionUpdatedAt: new Date().toISOString(),
        durationSec: activeZone.durationSec, currentIndex: activeZone.currentIndex, currentItemId: activeZone.currentItemId,
        currentTrack: activeZone.currentTrack, shuffle: activeZone.shuffle, repeat: activeZone.repeat,
        gaplessArmed: false, eventsActive: false });
      return response(activeZone);
    }
    if (method === "PUT" && zoneSuffix === "/queue") {
      const source = body.source as QueueSource;
      const ids = source.type === "tracks" ? source.trackIds
        : source.type === "album" ? suite.tracks!.map(item => item.id)
        : source.type === "playlist" ? playlist.items.map(item => item.track.id)
        : tracks.map(item => item.id);
      const index = body.startIndex ?? 0;
      activeZone = { ...activeZone, revision: ++revision, state: "playing", currentIndex: index,
        currentItemId: `qi-${index}`, currentTrack: tracks.find(item => item.id === ids[index]),
        queue: ids.map((id, position) => ({ itemId: `qi-${position}`, track: tracks.find(item => item.id === id)! })) };
      return response(activeZone);
    }
    if (method === "POST" && zoneSuffix === "/queue/items") {
      const item = tracks.find(item => item.id === body.source.trackIds[0])!;
      const position = body.position === "next" ? activeZone.currentIndex + 1 : activeZone.queue.length;
      const queue = [...activeZone.queue];
      queue.splice(position, 0, { itemId: `qi-${revision}`, track: item });
      activeZone = { ...activeZone, revision: ++revision, queue };
      return response(activeZone);
    }
    if (method === "POST" && zoneSuffix === "/queue/jump") {
      const index = activeZone.queue.findIndex(item => item.itemId === body.itemId);
      if (index < 0) throw new Error("Unknown queue item");
      activeZone = { ...activeZone, revision: ++revision, currentIndex: index, currentItemId: body.itemId,
        currentTrack: activeZone.queue[index].track, positionSec: 0 };
      return response(activeZone);
    }
    if (method === "DELETE" && zoneSuffix?.startsWith("/queue/items/")) {
      const itemId = decodeURIComponent(zoneSuffix.split("/").pop()!);
      const removedIndex = activeZone.queue.findIndex(item => item.itemId === itemId);
      const wasCurrent = activeZone.currentItemId === itemId;
      const queue = activeZone.queue.filter(item => item.itemId !== itemId);
      // Removing an item before the current one shifts the current index down.
      const currentIndex = removedIndex >= 0 && removedIndex < activeZone.currentIndex
        ? activeZone.currentIndex - 1 : activeZone.currentIndex;
      const current = wasCurrent ? undefined : queue[currentIndex];
      activeZone = { ...activeZone, revision: ++revision, queue, currentTrack: current?.track,
        currentItemId: current?.itemId, currentIndex: current ? currentIndex : -1 };
      return response(activeZone);
    }
    if (method === "DELETE" && zoneSuffix === "/queue") {
      activeZone = { ...activeZone, revision: ++revision, queue: [], currentTrack: undefined, currentItemId: undefined, currentIndex: -1 };
      return response(activeZone);
    }
    if (method === "GET" && path.endsWith("/state")) return response(undefined, 204);
    if (method === "PATCH" && path.startsWith("/api/v1/players/")) {
      return response({ zoneId: decodeURIComponent(path.split("/")[3]), renderer: connectedZone.renderer });
    }
    if (method === "PUT" && zoneSuffix === "/volume") {
      activeZone = { ...activeZone, revision: ++revision, volume: body.volume };
      return response(activeZone);
    }
    if (method === "PUT" && zoneSuffix === "/mute") {
      activeZone = { ...activeZone, revision: ++revision, muted: body.muted };
      stream().emit("zone.volume", { zoneId: activeZone.zoneId, revision: activeZone.revision,
        volume: activeZone.volume, muted: activeZone.muted });
      return response(activeZone);
    }
    if (method === "PUT" && zoneSuffix === "/shuffle") {
      activeZone = { ...activeZone, revision: ++revision, shuffle: body.enabled };
      return response(activeZone);
    }
    if (method === "PUT" && zoneSuffix === "/quality") {
      return response(activeZone);
    }
    if (method === "PUT" && zoneSuffix === "/repeat") {
      activeZone = { ...activeZone, revision: ++revision, repeat: body.mode };
      return response(activeZone);
    }
    if (method === "POST" && zoneSuffix === "/transport/seek") {
      activeZone = { ...activeZone, revision: ++revision, positionSec: body.positionSec };
      return response(activeZone);
    }
    if (method === "POST" && zoneSuffix === "/transfer") {
      const target = (options.zones ?? [connectedZone]).find(item => item.zoneId === body.toZoneId);
      if (!target) throw new Error("Unknown destination");
      connectedZone = { ...activeZone, zoneId: target.zoneId, renderer: target.renderer };
      return response({ zone: connectedZone, sourceStopped: true });
    }
    throw new Error(`Unhandled ${method} ${path}`);
  };

  // baseUrl "" keeps resolveUrl identity so relative /media paths stay usable.
  const client = new TacetClient({ baseUrl: window.location.origin, fetchImpl,
    eventSourceImpl: FakeEventSource as unknown as typeof EventSource });
  const previousClient = tacetClient;
  const previousAudio = Object.getOwnPropertyDescriptor(window, "Audio");
  // Keep the browser-player engine silent: never load or play real media.
  const fakeAudio = () => {
    const listeners = new Map<string, Set<EventListenerOrEventListenerObject>>();
    const audio = {
      src: "", preload: "", volume: 1, muted: false, currentTime: 0,
      duration: 0, paused: true, ended: false,
      play: () => Promise.resolve(), pause: () => { audio.paused = true; },
      load: () => {}, removeAttribute: () => {},
      canPlayType: () => "" as CanPlayTypeResult,
      addEventListener: (type: string, fn: EventListenerOrEventListenerObject) => {
        const set = listeners.get(type) ?? new Set();
        set.add(fn);
        listeners.set(type, set);
      },
      removeEventListener: (type: string, fn: EventListenerOrEventListenerObject) => {
        listeners.get(type)?.delete(fn);
      },
    };
    return audio as unknown as AudioLike;
  };
  Object.defineProperty(window, "Audio", { configurable: true, writable: true, value: function () { return fakeAudio(); } });
  selectTacetClient(client);
  // The app reads the route from the real URL; navigate before mounting.
  window.history.replaceState({}, "", path);
  saveZoneId(initialZone.zoneId);
  saveArea(null);
  FakeEventSource.streams = [];
  FakeEventSource.all = [];
  (window as unknown as Record<string, unknown>).__fakeStreams = FakeEventSource.all;
  const container = document.body.appendChild(document.createElement("div"));
  container.style.cssText = "position:fixed;inset:0;background:#09090b";
  const root = createRoot(container);
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0, staleTime: 0 } } });
  const cleanup = () => {
    root.unmount();
    container.remove();
    queryClient.clear();
    if (previousAudio) Object.defineProperty(window, "Audio", previousAudio);
    else delete (window as unknown as Record<string, unknown>).Audio;
    selectTacetClient(previousClient);
    saveZoneId("");
    saveArea(null);
    FakeEventSource.streams = [];
    FakeEventSource.all = [];
    delete (window as unknown as Record<string, unknown>).__fakeStreams;
    vi.restoreAllMocks();
    vi.useRealTimers();
  };
  onTestFinished(cleanup);
  root.render(<QueryClientProvider client={queryClient}>
    <BrowserRouter><App /></BrowserRouter>
  </QueryClientProvider>);
  await vi.waitFor(() => {
    const stream = FakeEventSource.streams.find(item => item.url.includes("/api/v1/events") && !item.closed);
    if (!stream) throw new Error("Server connection not established");
    stream.emit("snapshot", { zones: currentZones(), settings, qobuz, library,
      serverTime: new Date().toISOString(), groups: [] });
    stream.open();
  });
  const sectionHeading: Record<string, string> = {
    home: "Home", search: "Search", albums: "Albums", artists: "Artists", songs: "Songs",
    playlists: "Playlists", qobuz: "Qobuz", radio: "Radio", settings: "Settings",
  };
  const expected = sectionHeading[sectionFromPathname(window.location.pathname)] ?? "Home";
  await vi.waitFor(() => {
    expect(page.getByRole("heading", { name: expected, exact: true }).elements().length).toBeGreaterThan(0);
  });
  const stream = () => {
    const open = FakeEventSource.streams.filter(item => !item.closed && item.url.includes("/api/v1/events"));
    if (open.length !== 1) throw new Error(`Expected one live event stream, got ${open.length}`);
    return open[0];
  };
  return {
    page, userEvent, vi, expect, requests, tracks, suite, playlist,
    playlists,
    getZone: () => activeZone,
    historyUpdated(items: Album[]) {
      recentlyPlayed = items;
      stream().emit("history.updated", {});
    },
    playbackEvent() {
      stream().emit("zone.playback", { zoneId: activeZone.zoneId, revision: activeZone.revision,
        state: activeZone.state, positionSec: activeZone.positionSec, positionUpdatedAt: new Date().toISOString(),
        durationSec: activeZone.durationSec, currentIndex: activeZone.currentIndex, currentItemId: activeZone.currentItemId,
        currentTrack: activeZone.currentTrack, shuffle: activeZone.shuffle, repeat: activeZone.repeat,
        gaplessArmed: false, eventsActive: false });
    },
    zoneChanged(patch: Partial<ZoneSnapshot>) {
      activeZone = { ...activeZone, ...patch, revision: ++revision };
      this.playbackEvent();
    },
    queueEvent() {
      stream().emit("zone.queue", { zoneId: activeZone.zoneId, revision: activeZone.revision,
        currentIndex: activeZone.currentIndex, currentItemId: activeZone.currentItemId, currentTrack: activeZone.currentTrack,
        items: activeZone.queue });
    },
    queued(items: Array<{ itemId: string; track: Track }>) {
      activeZone = { ...activeZone, queue: items, revision: ++revision };
      this.queueEvent();
    },
    async navigate(to: string, then = to) {
      window.history.pushState({}, "", to);
      window.dispatchEvent(new PopStateEvent("popstate"));
      await vi.waitFor(() => expect(new URL(window.location.href).pathname).toBe(then));
    },
    failNextRequest() {
      failNextRequest = () => ({ code: "TEST_FAILURE", message: "Test server unavailable" });
    },
  };
}
