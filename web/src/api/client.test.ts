import { describe, expect, it, vi } from "vitest";
import { TacetAPIError, TacetClient } from "./client";
import { fmtAlbumQuality, fmtDuration, fmtQuality, isHiRes, streamModeLabel } from "./format";

describe("format helpers", () => {
  it("formats durations cleanly across seconds, minutes, and hours", () => {
    expect(fmtDuration(0)).toBe("0:00");
    expect(fmtDuration(65)).toBe("1:05");
    expect(fmtDuration(3661)).toBe("1:01:01");
    expect(fmtDuration(-5)).toBe("0:00");
  });

  it("formats PCM and DSD track quality badges", () => {
    expect(fmtQuality({ ext: ".flac", mime: "audio/flac", bitDepth: 24, sampleRate: 192000 })).toBe("FLAC 24-bit / 192 kHz");
    expect(fmtQuality({ ext: ".flac", mime: "audio/flac", bitDepth: 16, sampleRate: 44100 })).toBe("FLAC 16-bit / 44.1 kHz");
    expect(fmtQuality({ ext: ".dsf", mime: "audio/x-dsf", bitDepth: 1, sampleRate: 2822400 })).toBe("DSD64 (2.82 MHz)");
    expect(fmtAlbumQuality({ maxBitDepth: 24, maxSampleRate: 96000 })).toBe("24-bit / 96 kHz");
  });

  it("detects hi-res PCM and DSD tracks", () => {
    expect(isHiRes(16, 44100)).toBe(false);
    expect(isHiRes(16, 48000)).toBe(false);
    expect(isHiRes(24, 48000)).toBe(true);
    expect(isHiRes(24, 192000)).toBe(true);
    expect(isHiRes(1, 2822400)).toBe(true);
    expect(streamModeLabel("direct")).toBe("Handoff");
    expect(streamModeLabel("relay")).toBe("Relay");
  });
});

describe("TacetClient v2", () => {
  it("rejects implausible genre counts before requesting more", async () => {
    const fetchImpl = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ items: [{ name: "Jazz" }], limit: 1, offset: 0, total: 2147483647 }));
    const client = new TacetClient({ fetchImpl });
    await expect(client.listLibraryGenres()).rejects.toThrow("Invalid genre page");
    expect(fetchImpl).toHaveBeenCalledTimes(1);
  });

  it("loads the complete genre filter across library pages", async () => {
    const fetchImpl = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ items: [{ name: "Jazz" }], limit: 1, offset: 0, total: 2 }))
      .mockResolvedValueOnce(Response.json({ items: [{ name: "Soul" }], limit: 1, offset: 1, total: 2 }));
    const client = new TacetClient({ fetchImpl });
    const genres = await client.listLibraryGenres({ provider: "local" });
    expect(genres.items.map(g => g.name)).toEqual(["Jazz", "Soul"]);
    expect(fetchImpl.mock.calls[1][0]).toBe("/api/v2/library/genres?provider=local&offset=1");
  });

  it("resolves server-relative media paths while preserving absolute URLs", () => {
    const client = new TacetClient({ baseUrl: "http://nas.local:8080/" });
    expect(client.resolveUrl("/media/art/local:abc")).toBe("http://nas.local:8080/media/art/local:abc");
    expect(client.resolveUrl("https://static.qobuz.com/cover.jpg")).toBe("https://static.qobuz.com/cover.jpg");
    expect(client.resolveUrl("")).toBe("");
  });

  it("passes public playlist revisions through replace, append and import", async () => {
    const fetchImpl = vi.fn<typeof fetch>().mockImplementation(async () => Response.json({}));
    const client = new TacetClient({ fetchImpl });
    const snapshot = { playlistId: 42, snapshotRevision: "opaque" };
    const source = { type: "qobuzPlaylist", ...snapshot } as const;
    await client.zone("room").play(source, 3);
    await client.zone("room").addItems(source);
    await client.importQobuzPlaylist(42, "opaque");
    expect(fetchImpl.mock.calls.map(([, init]) => JSON.parse(String(init?.body)))).toEqual([
      { source, startIndex: 3 }, { source, position: "end", autoplay: true }, snapshot,
    ]);
  });

  it("uses zone facade routes and discriminated QueueSource payloads", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(async () =>
      new Response(JSON.stringify({ zoneId: "uuid:wiim", revision: 2 }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );
    const client = new TacetClient({ baseUrl: "http://localhost:8080/", fetchImpl: fetchMock });
    const zone = client.zone("uuid:wiim");

    await zone.play({ type: "album", albumId: "local:abc" }, 2);
    await zone.addItems({ type: "tracks", trackIds: ["qobuz:123"] }, { position: "next", autoplay: false });
    await zone.removeItem("qi_9");
    await zone.setVolume(140.4);
    await zone.seek(-12);

    expect(fetchMock.mock.calls[0][0]).toBe("http://localhost:8080/api/v2/zones/uuid%3Awiim/queue");
    expect(fetchMock.mock.calls[0][1]?.method).toBe("PUT");
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({
      source: { type: "album", albumId: "local:abc" },
      startIndex: 2,
    });

    expect(fetchMock.mock.calls[1][0]).toBe("http://localhost:8080/api/v2/zones/uuid%3Awiim/queue/items");
    expect(JSON.parse(String(fetchMock.mock.calls[1][1]?.body))).toEqual({
      source: { type: "tracks", trackIds: ["qobuz:123"] },
      position: "next",
      autoplay: false,
    });

    expect(fetchMock.mock.calls[2][0]).toBe("http://localhost:8080/api/v2/zones/uuid%3Awiim/queue/items/qi_9");
    expect(fetchMock.mock.calls[2][1]?.method).toBe("DELETE");

    expect(fetchMock.mock.calls[3][0]).toBe("http://localhost:8080/api/v2/zones/uuid%3Awiim/volume");
    expect(fetchMock.mock.calls[3][1]?.method).toBe("PUT");
    expect(JSON.parse(String(fetchMock.mock.calls[3][1]?.body))).toEqual({ volume: 100 });

    expect(fetchMock.mock.calls[4][0]).toBe("http://localhost:8080/api/v2/zones/uuid%3Awiim/transport/seek");
    expect(JSON.parse(String(fetchMock.mock.calls[4][1]?.body))).toEqual({ positionSec: 0 });
  });

  it("reads the radio library and saves/removes encoded station IDs without a track prefix", async () => {
    const initial = { favorites: [], recent: ["bbc-radio-1", "jazz-fm"] };
    const saved = { ...initial, favorites: ["rock/pop"] };
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json(initial))
      .mockResolvedValueOnce(Response.json(saved))
      .mockResolvedValueOnce(Response.json(initial));
    const client = new TacetClient({ fetchImpl: fetchMock });

    await expect(client.getRadioLibrary()).resolves.toEqual(initial);
    await expect(client.setRadioFavorite("rock/pop", true)).resolves.toEqual(saved);
    await expect(client.setRadioFavorite("rock/pop", false)).resolves.toEqual(initial);
    expect(fetchMock.mock.calls.map(([url, opts]) => [url, opts?.method ?? "GET"])).toEqual([
      ["/api/v2/radio/library", "GET"],
      ["/api/v2/radio/favorites/rock%2Fpop", "PUT"],
      ["/api/v2/radio/favorites/rock%2Fpop", "DELETE"],
    ]);
  });

  it("plays radio by station ID through the zone queue replacement route", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ zoneId: "uuid:wiim" }));
    const client = new TacetClient({ fetchImpl: fetchMock });

    await client.zone("uuid:wiim").play({ type: "radio", stationId: "jazz-fm" });

    expect(fetchMock).toHaveBeenCalledExactlyOnceWith("/api/v2/zones/uuid%3Awiim/queue", expect.objectContaining({
      method: "PUT",
      body: JSON.stringify({ source: { type: "radio", stationId: "jazz-fm" }, startIndex: 0 }),
    }));
  });

  it("surfaces structured API error envelopes as TacetAPIError", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(
      new Response(
        JSON.stringify({
          error: {
            code: "END_OF_QUEUE",
            message: "already at end of queue",
            retryable: false,
          },
        }),
        { status: 409, headers: { "Content-Type": "application/json" } },
      ),
    );
    const client = new TacetClient({ fetchImpl: fetchMock });

    await expect(client.zone("uuid:wiim").transport("next")).rejects.toMatchObject({
      name: "TacetAPIError",
      code: "END_OF_QUEUE",
      message: "already at end of queue",
      retryable: false,
      status: 409,
    } satisfies Partial<TacetAPIError>);
  });

  it("encodes search query params and album path segments and forwards AbortSignal", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(async () =>
      new Response(JSON.stringify({ tracks: [], albums: [] }), { status: 200 }),
    );
    const client = new TacetClient({ fetchImpl: fetchMock });
    const ac = new AbortController();

    await client.qobuzSearch("miles davis & coltrane", { limit: 20, offset: 40 }, { signal: ac.signal });
    await client.getLocalAlbum("local:a/b");

    expect(fetchMock.mock.calls[0][0]).toBe("/api/v2/qobuz/search?q=miles+davis+%26+coltrane&limit=20&offset=40");
    expect(fetchMock.mock.calls[0][1]?.signal).toBe(ac.signal);
    expect(fetchMock.mock.calls[1][0]).toBe("/api/v2/library/albums/local%3Aa%2Fb");
  });

  it("reads radio home and station details without requesting streams", async () => {
    const station = { id: "jazz/fm", name: "Jazz FM", countryCode: "FR", region: "", genres: ["Jazz"], languages: [], aliases: ["rb-a"] };
    const home = { stationCount: 1, featured: [station], world: [], collections: [], popularGenres: ["Jazz"],
      filters: { countries: ["FR"], genres: ["Jazz"], languages: [] } };
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json(home)).mockResolvedValueOnce(Response.json(station));
    const client = new TacetClient({ fetchImpl: fetchMock });
    await expect(client.getRadioHome()).resolves.toEqual(home);
    await expect(client.getRadioStation(station.id)).resolves.toEqual(station);
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(["/api/v2/radio/home", "/api/v2/radio/stations/jazz%2Ffm"]);
  });

  it("encodes paged radio filters and sends only the permitted nearby fields without browser caching", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(async () => Response.json({ stations: [], total: 0 }));
    const client = new TacetClient({ fetchImpl: fetchMock });
    const { signal } = new AbortController();
    await client.getRadioStations({}, { signal });
    await client.getRadioStations({ q: "R&B FM", collection: "easy/listening", genre: "Soul", country: "US",
      language: "english", sort: "desc", offset: 36, limit: 36 }, { signal });
    await client.getRadioStations({ q: "jazz", includeDirectory: true }, { signal });
    const location = { lat: 0, lon: -1.23, country: "GB", region: "South East", city: "Oxford", radius: 8, includeDirectory: true };
    await client.getRadioNearby(location, { signal });
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
      "/api/v2/radio/stations",
      "/api/v2/radio/stations?q=R%26B+FM&collection=easy%2Flistening&genre=Soul&country=US&language=english&sort=desc&offset=36&limit=36",
      "/api/v2/radio/stations?q=jazz&includeDirectory=true",
      "/api/v2/radio/nearby?lat=0&lon=-1.23&country=GB&region=South+East&includeDirectory=true",
    ]);
    for (const [, options] of fetchMock.mock.calls) expect(options).toMatchObject({ signal, cache: "no-store" });
  });

  it("queries unified library search and qobuz artist endpoints", async () => {
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ query: "al green", artists: [], albums: [], tracks: [] }), { status: 200 }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ artist: { id: 42, name: "Al Green" }, albums: [] }), { status: 200 }),
      );
    const client = new TacetClient({ fetchImpl: fetchMock });

    await client.searchLibrary("al green", 8);
    await client.qobuzArtist({ name: "Al Green", limit: 50 });

    expect(fetchMock.mock.calls[0][0]).toBe("/api/v2/library/search?q=al+green&limit=8");
    expect(fetchMock.mock.calls[1][0]).toBe("/api/v2/qobuz/artist?name=Al+Green&limit=50");
  });

  it("rejects empty or non-JSON 2xx responses with TacetAPIError", async () => {
    const emptyFetch = vi.fn<typeof fetch>().mockResolvedValue(new Response("", { status: 200 }));
    await expect(new TacetClient({ fetchImpl: emptyFetch }).listZones()).rejects.toMatchObject({
      name: "TacetAPIError",
      code: "INVALID_RESPONSE",
      status: 200,
    });

    const htmlFetch = vi.fn<typeof fetch>().mockResolvedValue(new Response("<html>proxy error</html>", { status: 200 }));
    await expect(new TacetClient({ fetchImpl: htmlFetch }).listZones()).rejects.toMatchObject({
      name: "TacetAPIError",
      code: "INVALID_RESPONSE",
      status: 200,
    });
  });

  it("leaves native retries alone and replaces only terminal SSE streams with capped backoff", () => {
    const sources: Source[] = [];
    class Source extends EventTarget {
      static CLOSED = 2;
      readyState = 0;
      onerror: (() => void) | null = null;
      onopen: (() => void) | null = null;
      close = vi.fn();
      constructor(readonly url: string) {
        super();
        sources.push(this);
      }
    }
    const client = new TacetClient({ eventSourceImpl: Source as unknown as typeof EventSource });
    const onOpen = vi.fn();
    const onError = vi.fn();
    const onSnapshot = vi.fn();
    vi.useFakeTimers();
    const unsubscribe = client.subscribeEvents({ onOpen, onError, onSnapshot }, ["room"]);
    try {
      sources[0].onerror?.(); // CONNECTING: the browser owns the retry.
      vi.advanceTimersByTime(120_000);
      expect(onError).toHaveBeenCalledOnce();
      expect(sources).toHaveLength(1);
      expect(sources[0].close).not.toHaveBeenCalled();

      for (const delay of [1000, 2000, 4000, 8000, 10000, 10000]) {
        const count = sources.length;
        const current = sources[count - 1];
        current.readyState = Source.CLOSED;
        current.onerror?.();
        current.onerror?.();
        vi.advanceTimersByTime(delay - 1);
        expect(sources).toHaveLength(count);
        vi.advanceTimersByTime(1);
        expect(sources).toHaveLength(count + 1);
        expect(current.close).toHaveBeenCalledOnce();
      }
      const recovered = sources.at(-1)!;
      expect(recovered.url).toBe(sources[0].url);
      recovered.onopen?.();
      expect(onOpen).toHaveBeenCalledOnce();
      for (const source of [sources[0], recovered]) {
        source.dispatchEvent(new MessageEvent("snapshot", { data: "{}" }));
      }
      expect(onSnapshot).toHaveBeenCalledOnce();
      const count = sources.length;
      recovered.readyState = Source.CLOSED;
      recovered.onerror?.();
      vi.advanceTimersByTime(1000);
      expect(sources).toHaveLength(count + 1);
      const last = sources.at(-1)!;
      last.readyState = Source.CLOSED;
      last.onerror?.();
      unsubscribe();
      expect(vi.getTimerCount()).toBe(0);
      vi.advanceTimersByTime(120_000);
      expect(sources).toHaveLength(count + 1);
    } finally {
      unsubscribe();
      vi.useRealTimers();
    }
  });

  it("subscribes to split SSE events using injectable EventSource", () => {
    const listeners = new Map<string, (ev: MessageEvent<string>) => void>();
    const closeSpy = vi.fn();
    let capturedURL = "";

    class FakeEventSource {
      onopen: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor(url: string) {
        capturedURL = url;
      }
      addEventListener(name: string, fn: (ev: MessageEvent<string>) => void) {
        listeners.set(name, fn);
      }
      close() {
        closeSpy();
      }
    }

    const client = new TacetClient({
      baseUrl: "http://localhost:8080",
      eventSourceImpl: FakeEventSource as unknown as typeof EventSource,
    });

    const onVolume = vi.fn();
    const onHomeUpdated = vi.fn();
    const unsub = client.subscribeEvents({ onVolume, onHomeUpdated }, ["uuid:living", "uuid:office"]);
    expect(capturedURL).toBe("http://localhost:8080/api/v2/events?zone=uuid%3Aliving&zone=uuid%3Aoffice");

    listeners.get("zone.volume")?.({
      data: JSON.stringify({ zoneId: "uuid:living", revision: 5, volume: 42, muted: false }),
    } as MessageEvent<string>);

    listeners.get("home.updated")?.(new MessageEvent("home.updated", { data: JSON.stringify({ sections: ["popular"] }) }));
    expect(onHomeUpdated).toHaveBeenCalledWith({ sections: ["popular"] });
    expect(onVolume).toHaveBeenCalledWith({ zoneId: "uuid:living", revision: 5, volume: 42, muted: false });
    unsub();
    expect(closeSpy).toHaveBeenCalledTimes(1);
  });

  it("authenticates remote player command streams without cookies or a token in the URL", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 204 }));
    const client = new TacetClient({ baseUrl: "http://nas.local:4320", fetchImpl: fetchMock });
    const close = client.subscribePlayerCommands("player:test", {}, "player-token");
    try {
      await vi.waitFor(() => expect(fetchMock).toHaveBeenCalled());
      const [url, init] = fetchMock.mock.calls[0];
      expect(String(url)).toBe("http://nas.local:4320/api/v2/players/player%3Atest/commands");
      expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer player-token");
    } finally {
      close();
    }
  });

  it("attaches the browser player token to /api/v2/ calls, and omits it when unset or overridden", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(
      async () => new Response("[]", { status: 200, headers: { "Content-Type": "application/json" } }),
    );
    const client = new TacetClient({ baseUrl: "http://localhost:8080", fetchImpl: fetchMock });
    const headerOf = (call: number) => new Headers(fetchMock.mock.calls[call]?.[1]?.headers);

    // No player token set -> zone API calls carry no x-player-token.
    await client.listZones();
    expect(headerOf(0).get("x-player-token")).toBeNull();

    // Once set, /api/v2/ calls present the token so the server can authorize control
    // of the tab's own (private-by-default) zone.
    client.setPlayerToken("browser-token");
    await client.listZones();
    expect(headerOf(1).get("x-player-token")).toBe("browser-token");

    // An explicit Authorization header wins; the ambient token is not layered on top.
    await client.request("/api/v2/zones", { headers: { Authorization: "Bearer other" } });
    expect(headerOf(2).get("Authorization")).toBe("Bearer other");
    expect(headerOf(2).get("x-player-token")).toBeNull();

    // Clearing the token (player disabled) stops attaching it.
    client.setPlayerToken("");
    await client.listZones();
    expect(headerOf(3).get("x-player-token")).toBeNull();
  });

  it("encodes unified library filters, version controls, and remote sync calls", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(async () =>
      new Response(JSON.stringify({ items: [], total: 0 }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );
    const client = new TacetClient({ baseUrl: "http://localhost:8080/", fetchImpl: fetchMock });

    await client.listLibraryAlbums({ q: "miles", source: "remote", sort: "plays", groupVersions: true, limit: 50 });
    await client.listLibraryTracks({ genre: "Jazz", artist: "Miles Davis", sort: "quality", dir: "desc" });
    await client.getHeavyRotation(30, 12);
    await client.addRemoteAlbum("qobuz", "alb-99");
    await client.setPrimaryVersion("local:abc");
    await client.syncLibrary("qobuz", true);

    expect(fetchMock.mock.calls[0][0]).toBe(
      "http://localhost:8080/api/v2/library/albums?q=miles&source=remote&sort=plays&groupVersions=true&limit=50",
    );
    expect(fetchMock.mock.calls[1][0]).toBe(
      "http://localhost:8080/api/v2/library/tracks?artist=Miles+Davis&genre=Jazz&sort=quality&dir=desc",
    );
    expect(fetchMock.mock.calls[2][0]).toBe(
      "http://localhost:8080/api/v2/library/heavy-rotation?days=30&limit=12",
    );
    expect(fetchMock.mock.calls[3][0]).toBe("http://localhost:8080/api/v2/library/remote/albums");
    expect(JSON.parse(String(fetchMock.mock.calls[3][1]?.body))).toEqual({ provider: "qobuz", externalId: "alb-99" });
    expect(fetchMock.mock.calls[4][0]).toBe("http://localhost:8080/api/v2/library/albums/local%3Aabc/primary");
    expect(fetchMock.mock.calls[5][0]).toBe("http://localhost:8080/api/v2/library/sync?provider=qobuz&wait=true");
  });

  it("starts zone radio with track, album, or artist seed", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          zone: { zoneId: "player:web", queue: [], currentIndex: 0 },
          station: { seedKind: "track", seedLabel: "So What", trackCount: 25, sourceCounts: { recommender: 24 } },
        }),
        { status: 200 },
      ),
    );
    const client = new TacetClient({ fetchImpl: fetchMock });

    const res = await client.zone("player:web").startRadio({ kind: "track", id: "local:t1", scope: "local" });
    expect(fetchMock.mock.calls[0][0]).toBe("/api/v2/zones/player%3Aweb/radio");
    expect(fetchMock.mock.calls[0][1]?.method).toBe("POST");
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({
      kind: "track",
      id: "local:t1",
      scope: "local",
    });
    expect(res.station.trackCount).toBe(25);
  });

  it("fetches playlist suggestions with scope and exclude query params", async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          tracks: [{ id: "qobuz:10", title: "English Harbour", artist: "The Barr Brothers" }],
          sourceCounts: { qobuz_dynamic: 1 },
          signalsUsed: ["recommender", "qobuz"],
        }),
        { status: 200 },
      ),
    );
    const client = new TacetClient({ fetchImpl: fetchMock });

    const res = await client.getPlaylistSuggestions("local:p1", {
      limit: 12,
      scope: "qobuz",
      exclude: "qobuz:1,local:2",
    });
    expect(fetchMock.mock.calls[0][0]).toBe(
      "/api/v2/playlists/local%3Ap1/suggestions?limit=12&scope=qobuz&exclude=qobuz%3A1%2Clocal%3A2",
    );
    expect(res.tracks).toHaveLength(1);
    expect(res.signalsUsed).toEqual(["recommender", "qobuz"]);
  });
});
