// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "@/App";
import { tacetClient, type EventHandlers } from "@/api/client";
import { readGeoIp, saveArea } from "@/lib/radio/location";
import type { DirectoryStation, RadioCatalog, Track, ZoneSnapshot } from "@/api/types";
import { saveZoneId, useTacet } from "@/hooks/useTacet";

// Skip local audio setup, but exercise real zone selection and playback actions.
vi.mock("@/hooks/useLocalPlayer", () => ({
  useLocalPlayer: () => ({
    browserPlayer: { enabled: false, needsUnlock: false },
    nativePlayer: {},
    tacet: useTacet(),
  }),
}));

const stream = "https://example.com/live.mp3";
const hlsStream = "https://example.com/live.m3u8";
const catalog: RadioCatalog = {
  schema_version: 4,
  generated_at: "2026-12-11T02:11:10+00:00",
  featured: [],
  collections: [],
  station_count: 2,
  stations: [
    {
      id: "jazz-fm", name: "Jazz FM", genres: ["jazz"], country: "FR", homepage: "https://example.com/jazz", artwork: null,
      urls: [stream],
      streams: [{ url: stream, format: "audio", content_type: "audio/mpeg", codec: "mp3", bitrate: 128, bitrate_source: "icy-br" }],
      radiobrowser: [{ stationuuid: "jazz", language: null }],
    },
    {
      id: "public-fm", name: "Public FM", genres: ["folk"], homepage: "javascript:alert(1)", artwork: null,
      urls: [hlsStream],
      streams: [{ url: hlsStream, format: "hls", content_type: "application/vnd.apple.mpegurl", codec: "aac", profile: "AAC-LC", renditions: [
        { bandwidth_kbps: 320, codecs: "mp4a.40.2", codec: "aac", profile: "AAC-LC",
          bitrate: 256, bitrate_source: "measured", sample_rate: 48000, channels: 2 },
        { bandwidth_kbps: 96, codecs: "mp4a.40.2" },
      ] }],
      radiobrowser: [],
    },
  ],
};

function makeZone(zoneId: string, name: string): ZoneSnapshot {
  return {
    zoneId,
    revision: 1,
    renderer: {
      id: zoneId, kind: "upnp", name, location: "", host: "", hasVolume: false,
      supportsSetNext: false, supportsSeek: false, supportsEvents: false, sinkProtocols: [],
    },
    state: "stopped",
    positionSec: 0,
    positionUpdatedAt: "",
    durationSec: 0,
    volume: 50,
    muted: false,
    currentIndex: -1,
    queue: [],
    gaplessArmed: false,
    eventsActive: false,
  };
}

let root: Root;
let container: HTMLDivElement;
let client: QueryClient;
let events: EventHandlers;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() })));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(tacetClient, "getRadioLibrary").mockResolvedValue({ favorites: [], recent: [] });
  vi.spyOn(tacetClient, "subscribeEvents").mockImplementation((handlers) => {
    events = handlers;
    return () => {};
  });
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
  client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0, staleTime: Infinity } } });
});

afterEach(async () => {
  await act(() => root.unmount());
  client.clear();
  container.remove();
  saveZoneId("");
  vi.useRealTimers();
  saveArea(null);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const render = (path: string) => act(() => root.render(
  <QueryClientProvider client={client}>
    <MemoryRouter initialEntries={[path]}><App /></MemoryRouter>
  </QueryClientProvider>,
));
const stage = () => container.querySelector("main")!;
const sidebar = () => container.querySelector<HTMLAnchorElement>('aside a[href="/radio"]')!;
const button = (name: string) => [...stage().querySelectorAll("button")].find((el) => el.textContent === name)!;
const waitForText = (text: string) => vi.waitFor(() => expect(stage().textContent).toContain(text));
const stationButton = (label: string) => stage().querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;

function setFilter(value: string) {
  const input = stage().querySelector<HTMLInputElement>('input[type="search"]')!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function setGenre(value: string) {
  const select = stage().querySelector<HTMLSelectElement>('select[aria-label="Genre"]')!;
  select.value = value;
  select.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("Radio Now Playing", () => {
  it("uses the station cover in both players and Now Playing when artwork is missing or fails", async () => {
    const track: Track = {
      id: "radio:rb-cbc", source: "radio", title: "CBC Radio 1 Toronto", artist: "", album: "Internet Radio",
      durationSec: 0, mime: "audio/mpeg", ext: "",
    };
    const zone = { ...makeZone("uuid:den", "Den"), state: "playing", currentTrack: track } satisfies ZoneSnapshot;
    saveZoneId(zone.zoneId);
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(catalog)));
    await render("/radio?player=1");
    const update = (currentTrack: Track) => act(() => events.onZonesUpdated?.({ zones: [{ ...zone, currentTrack }] }));
    await update(track);
    const surfaces = [container.querySelector("footer")!,
      [...container.querySelectorAll("button")].find(el => el.textContent?.includes("· Den"))!,
      container.querySelector('[role="dialog"][aria-label="Now Playing"]')!];
    const marks = () => surfaces.map(el => el.querySelector(".radio-mark")?.textContent);
    expect(marks()).toEqual(["CBC", "CBC", "CBC"]);
    await update({ ...track, artworkUrl: "/cbc.png" });
    expect(marks()).toEqual([undefined, undefined, undefined]);
    await act(() => {
      for (const el of surfaces) el.querySelector('img[src$="/cbc.png"]')!.dispatchEvent(new Event("error"));
    });
    expect(marks()).toEqual(["CBC", "CBC", "CBC"]);
    await update({ ...track, id: "radio:wncw-88-7", title: "WNCW 88.7" });
    expect(marks()).toEqual(["WNCW", "WNCW", "WNCW"]);
    await update({ ...track, id: "song", source: "local" });
    expect(marks()).toEqual([undefined, undefined, undefined]);
  });

  it.each([
    ["station placeholder", "", "Internet Radio", "Internet Radio"],
    ["no metadata", "  ", "", "Internet Radio"],
    ["stream metadata", "", "Late Night Jazz", "Late Night Jazz"],
    ["artist metadata", "Miles Davis", "Internet Radio", "Miles Davis"],
  ])("shows the right second line with %s on desktop, mobile, and the overlay", async (_, artist, album, subtitle) => {
    const track: Track = {
      id: "radio:jazz-fm", source: "radio", provider: "radio", title: "Jazz FM", artist, album,
      durationSec: 0, mime: "audio/mpeg", ext: "",
    };
    const zone = { ...makeZone("uuid:den", "Den"), state: "playing", currentTrack: track } satisfies ZoneSnapshot;
    saveZoneId(zone.zoneId);
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(catalog)));
    await render("/radio?player=1");
    await act(() => events.onZonesUpdated?.({ zones: [zone] }));

    const desktop = container.querySelector('footer[aria-label="Player controls"]')!;
    const mobile = [...container.querySelectorAll("button")].find((el) => el.textContent?.includes("· Den"))!;
    const overlay = container.querySelector('[role="dialog"][aria-label="Now Playing"]')!;
    const overlaySubtitle = overlay.querySelector("h1")!.parentElement!.nextElementSibling!;
    for (const surface of [desktop, overlay]) {
      expect(surface.querySelector('[aria-label="Add Jazz FM to favorites"]')).not.toBeNull();
    }
    for (const surface of [desktop, mobile, overlaySubtitle]) {
      expect(surface.textContent).toContain(subtitle);
    }
    // The mini-player itself is a button; only the desktop and overlay offer artist navigation.
    for (const surface of [desktop, overlaySubtitle]) {
      const subtitleElement = [...surface.querySelectorAll("button, span")].find((el) => el.textContent === subtitle);
      expect(subtitleElement?.tagName).toBe(artist.trim() ? "BUTTON" : "SPAN");
    }
    const signalTrigger = 'button[aria-label="Show audio signal path (Live)"]';
    expect(desktop.querySelector(signalTrigger)).not.toBeNull();
    expect(overlay.querySelector(signalTrigger)?.textContent).toBe("Internet RadioMPEG audio");
  });
});

describe("Radio route", () => {
  it("keeps wide call signs, complete short names and international initials on station covers", async () => {
    const names = ["WNCW 88.7", "Dublab", "Birdsong FM", "東京放送", "𐐀𐐁𐐂𐐃𐐄𐐅 Music", "🎧"];
    const stations = names.map((name, i) => ({ ...catalog.stations[0], id: `station-${i}`, name }));
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...catalog, stations })));
    await render("/radio?browse=all");
    await waitForText("WNCW 88.7");
    const marks = names.map(name => stationButton(`Play ${name}`).querySelector(".radio-mark")?.textContent);
    expect(marks).toEqual(["WNCW", "Dublab", "BF", "東京放送", "𐐀M", "FM"]);
  });

  it("fills the home shelves from available stations when the published featured list is empty", async () => {
    const stations = Array.from({ length: 9 }, (_, i) => ({ ...catalog.stations[1], id: `s-${i}`, name: `Station ${i}`,
      description: `Music ${i}` }));
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...catalog, stations })));
    await render("/radio");
    await waitForText("On the dial");
    const picks = stage().querySelector('section[aria-label="On the dial"]')!;
    expect(picks.querySelectorAll(".radio-poster")).toHaveLength(3);
    expect(picks.textContent).toContain("Music");
    expect(stage().querySelectorAll(".radio-local li")).toHaveLength(6);
    expect(stage().textContent).not.toContain("Collections");
  });

  it("uses v4 artwork, ordered collections, all sounds and secondary directory aliases", async () => {
    const artwork = `artwork/${"a".repeat(64)}.png`;
    const stations = catalog.stations.map(({ id, name, streams }, i) => ({
      id, name, streams, artwork, country: "FR", homepage: null, genres: i ? [] : ["jazz", "soul"],
      radiobrowser: i ? [] : [{ stationuuid: "one", language: null }, { stationuuid: "two", language: "French" }],
    }));
    const collections = [{ id: "slow", name: "Slow Hours", description: "Late listening", station_ids: ["public-fm", "jazz-fm"] }];
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: ["rb-two"], recent: [] });
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json({ schema_version: 4, stations, collections })));
    await render("/radio");
    await waitForText("Slow Hours");
    expect(stage().querySelector('section[aria-label="Your stations"]')?.textContent).toContain("Jazz FM");
    expect(button("Soul")).toBeTruthy();
    await act(() => [...stage().querySelectorAll("button")].find(el => el.textContent?.includes("Slow Hours"))!.click());
    await waitForText("Late listening");
    expect(stage().textContent!.indexOf("Public FM")).toBeLessThan(stage().textContent!.indexOf("Jazz FM"));
    expect(stage().textContent).toContain("Jazz, Soul · France");
    expect(stationButton("Remove Jazz FM from favorites")).toBeTruthy();
    expect(stationButton("Play Jazz FM").querySelector("img")?.getAttribute("src")).toBe(`/api/v1/radio/${artwork}`);
  });

  it.each([1, 2, 3, 5])("rejects schema v%i instead of displaying stations", async (schema_version) => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...catalog, schema_version })));
    await render("/radio");
    await waitForText("Unsupported radio catalog format");
    expect(stage().textContent).not.toContain("Jazz FM");
  });

  it("opens a direct link and filters schema v4 without fetching streams", async () => {
    let respond!: (res: Response) => void;
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(() => new Promise((resolve) => { respond = resolve; }));
    vi.stubGlobal("fetch", fetchMock);
    await render("/radio");
    expect(sidebar().getAttribute("aria-current")).toBe("page");
    expect(stage().querySelector("h1")?.textContent).toBe("Radio");
    expect(stage().textContent).toContain("Loading radio catalog");
    expect(fetchMock).toHaveBeenCalledWith("/api/v1/radio/catalog", expect.objectContaining({ signal: expect.any(AbortSignal) }));
    await act(() => respond(Response.json(catalog)));
    await waitForText("Jazz FM");
    expect(stage().textContent).toContain("Around the world");
    await act(() => button("All stations").click());
    expect(stage().textContent).toContain("2 stations");
    expect(stage().textContent).toContain("Jazz · France");
    const links = [...stage().querySelectorAll("a")];
    expect(links.map((link) => link.href)).toEqual(["https://example.com/jazz", "https://github.com/nchapman/tacet-radio"]);
    expect(links[0].rel).toBe("noopener noreferrer");
    expect(stage().innerHTML).not.toContain(stream);
    expect(stage().innerHTML).not.toContain(hlsStream);
    expect(stage().textContent).toContain("Choose a playback device in the player bar");
    expect(stationButton("Play Jazz FM").disabled).toBe(true);
    await act(() => stationButton("Play Jazz FM").click());

    await act(() => setFilter("  JAZZ france  "));
    expect(stage().textContent).toContain("1 of 2 stations");
    expect(stage().textContent).not.toContain("Public FM");
    await act(() => setGenre("Folk"));
    expect(stage().textContent).toContain("No stations match your filters.");
    await act(() => button("Clear filters").click());
    expect(stage().textContent).toContain("Public FM");
    await act(() => setGenre("Jazz"));
    expect(stage().textContent).not.toContain("Public FM");
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("keeps the country constraint when adding a genre to a home search", async () => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(catalog)));
    await render("/radio");
    await waitForText("Around the world");
    await act(() => setFilter("fm"));
    const country = stage().querySelector<HTMLSelectElement>('select[aria-label="Country"]')!;
    await act(() => {
      country.value = "France";
      country.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await act(() => setGenre("Folk"));
    expect(stage().textContent).toContain("No stations match your filters.");
    await act(() => button("Clear filters").click());
    expect(stage().textContent).toContain("2 stations");
  });

  it("refreshes presets when another controller saves or a delayed start is confirmed", async () => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(catalog)));
    await render("/radio");
    await waitForText("Jazz FM");
    expect(stage().textContent).not.toContain("Your stations");
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: ["public-fm", "retired"], recent: ["jazz-fm"] });
    await act(() => events.onRadioLibraryUpdated?.());
    await waitForText("Your stations");
    const presets = stage().querySelector('section[aria-label="Your stations"]')!;
    expect(presets.textContent).toContain("Public FM");
    expect(presets.textContent).not.toContain("retired");
    await act(() => button("Recent").click());
    expect(presets.textContent).toContain("Jazz FM");
    expect(presets.textContent).not.toContain("Public FM");
  });

  it("replaces the selected zone's queue with a station only when Play is pressed", async () => {
    const track: Track = {
      id: "radio:jazz-fm", source: "radio", title: "Jazz FM", artist: "", album: "", durationSec: 0,
      mime: "audio/mpeg", ext: ".mp3",
    };
    const kitchen: ZoneSnapshot = { ...makeZone("uuid:kitchen", "Kitchen"), state: "playing", currentTrack: track };
    const den = makeZone("uuid:den", "Den");
    saveZoneId(den.zoneId);
    let respond!: (response: Response) => void;
    const queuePath = "/api/v1/zones/uuid%3Aden/queue";
    const fetchMock = vi.fn<typeof fetch>().mockImplementation((url) => {
      if (url === "/api/v1/radio/catalog") return Promise.resolve(Response.json(catalog));
      if (url === queuePath) return new Promise((resolve) => { respond = resolve; });
      throw new Error(`Unexpected request: ${url}`);
    });
    vi.stubGlobal("fetch", fetchMock);
    await render("/radio");
    await act(() => events.onZonesUpdated?.({ zones: [kitchen, den] }));
    await waitForText("Jazz FM");
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(stationButton("Play Jazz FM").closest("li")?.textContent).not.toContain("Playing");

    await act(() => stationButton("Play Jazz FM").click());
    expect(fetchMock).toHaveBeenLastCalledWith(queuePath, expect.objectContaining({
      method: "PUT",
      body: JSON.stringify({ source: { type: "radio", stationId: "jazz-fm" }, startIndex: 0 }),
    }));
    expect(stationButton("Starting Jazz FM…").disabled).toBe(true);
    expect(stationButton("Play Public FM").disabled).toBe(true);

    await act(() => respond(Response.json({
      ...den, revision: 2, state: "playing", currentIndex: 0, currentItemId: "qi_1", currentTrack: track,
      queue: [{ itemId: "qi_1", track }],
    } satisfies ZoneSnapshot)));
    expect(stationButton("Play Jazz FM").closest("li")?.textContent).toContain("Playing");
    expect(stationButton("Play Public FM").disabled).toBe(false);
    expect(fetchMock).toHaveBeenCalledTimes(2);

    const trigger = container.querySelector<HTMLButtonElement>('button[aria-label="Show audio signal path (Live)"]')!;
    await act(() => trigger.click());
    const signalPath = document.body.querySelector('[role="dialog"][aria-label="Signal path"]')!;
    expect(signalPath.textContent).toContain("Server Relay");
    expect(signalPath.textContent).toContain("Live stream");
    expect(signalPath.textContent).not.toMatch(/bit-perfect|lossless|gapless|direct/i);
  });

  it("lets the backend decide HLS playability and re-enables Play after a queue error", async () => {
    const zone = makeZone("uuid:den", "Den");
    saveZoneId(zone.zoneId);
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json(catalog))
      .mockResolvedValueOnce(Response.json({ error: { message: "Station unavailable" } }, { status: 422 }));
    vi.stubGlobal("fetch", fetchMock);
    await render("/radio");
    await act(() => events.onZonesUpdated?.({ zones: [zone] }));
    await waitForText("Public FM");
    expect(stationButton("Play Public FM").disabled).toBe(false);
    await act(() => stationButton("Play Public FM").click());
    expect(fetchMock).toHaveBeenLastCalledWith("/api/v1/zones/uuid%3Aden/queue", expect.objectContaining({
      method: "PUT",
      body: JSON.stringify({ source: { type: "radio", stationId: "public-fm" }, startIndex: 0 }),
    }));
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("Station unavailable");
    expect(stationButton("Play Public FM").disabled).toBe(false);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("shows an API error and can retry to an empty catalog", async () => {
    const fetchMock = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ error: { message: "Catalog temporarily unavailable" } }, { status: 503 }))
      .mockResolvedValueOnce(Response.json({ ...catalog, station_count: 0, stations: [] }));
    vi.stubGlobal("fetch", fetchMock);
    await render("/radio");
    await waitForText("Could not load the radio catalog.");
    expect(stage().querySelector('[role="alert"]')?.textContent).toContain("Catalog temporarily unavailable");
    await act(() => button("Retry").click());
    await waitForText("No stations are available in the catalog.");
    expect(stage().querySelector('[role="alert"]')).toBeNull();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it.each(["sidebar", "Home shortcut"])("navigates from the %s without adding bottom tabs", async (entry) => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockImplementation(async (url) => Response.json(
      url === "/api/v1/radio/catalog" ? catalog : { items: [], mixes: [] },
    )));
    await render("/");
    expect(container.querySelector('nav[aria-label="Mobile navigation"] a[href="/radio"]')).toBeNull();
    expect(sidebar().hasAttribute("aria-current")).toBe(false);
    const shortcut = stage().querySelector<HTMLAnchorElement>('a[href="/radio"]')!;
    expect(shortcut.classList.contains("lg:hidden")).toBe(true);
    await act(() => (entry === "sidebar" ? sidebar() : shortcut).click());
    await waitForText("Jazz FM");
    expect(sidebar().getAttribute("aria-current")).toBe("page");
  });
});

function directoryStation(n: number, name: string): DirectoryStation {
  return {
    id: `rb-00000000-0000-4000-8000-${String(n).padStart(12, "0")}`, name, countryCode: "", region: "", language: "",
    tags: [], votes: 0, clicks: 0,
  };
}

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

describe("Radio Browser", () => {
  it("debounces only eligible queries, aborts stale work, and puts instant catalog matches first by UUID", async () => {
    const alias = directoryStation(1, "Jazz duplicate");
    const jazz = catalog.stations[0];
    const remote = { ...directoryStation(2, "A Jazz station"), tags: ["jazz"], countryCode: "CA", homepage: "javascript:alert(1)" };
    const request = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ ...catalog, stations: [
        { ...jazz, radiobrowser: [{ ...jazz.radiobrowser[0], stationuuid: alias.id.slice(3) }] }, catalog.stations[1],
      ] }))
      .mockImplementationOnce(() => new Promise(() => {}))
      .mockResolvedValueOnce(Response.json({ stations: [remote, alias, remote] }))
      .mockResolvedValueOnce(new Response(null, { status: 503 }));
    vi.stubGlobal("fetch", request);
    await render("/radio?browse=all");
    await waitForText("Jazz FM");
    vi.useFakeTimers();
    for (const value of ["", " j ", "x".repeat(121)]) {
      await act(() => setFilter(value));
      await advance(500);
    }
    await act(() => setFilter("ja"));
    await advance(200);
    await act(() => setFilter("jaz"));
    await advance(200);
    expect(request).toHaveBeenCalledTimes(1);
    expect(stage().textContent).toContain("Jazz FM");
    expect(stage().textContent).toContain("Searching Radio Browser");
    await advance(100);
    const signal = request.mock.calls[1][1]!.signal!;
    expect(signal.aborted).toBe(false);
    await act(() => setFilter(" Jazz  "));
    expect(signal.aborted).toBe(true);
    await advance(300);
    expect(request.mock.calls[2][0]).toBe("/api/v1/radio/directory?query=Jazz");
    const plays = () => [...stage().querySelectorAll('li button[aria-label^="Play "]')].map(b => b.getAttribute("aria-label"));
    expect(plays()).toEqual(["Play Jazz FM", "Play A Jazz station"]);
    expect(stage().querySelector('[aria-label="A Jazz station website"]')).toBeNull();
    await act(() => setGenre("Jazz"));
    expect(plays()).toHaveLength(2);
    await act(() => setFilter("france"));
    expect(plays()).toEqual(["Play Jazz FM"]);
    await advance(300);
    expect(stage().textContent).toContain("Radio Browser is unavailable");
    expect(plays()).toEqual(["Play Jazz FM"]);
  });

  it("preserves directory relevance until the listener chooses alphabetical order", async () => {
    const stations = [directoryStation(1, "Jazz"), directoryStation(2, "A Jazz station")];
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json(catalog))
      .mockResolvedValueOnce(Response.json({ stations })));
    await render("/radio");
    await waitForText("Jazz FM");
    await act(() => setFilter("Jazz"));
    await waitForText("A Jazz station");
    const names = () => [...stage().querySelectorAll('li button[aria-label^="Play "]')].map(b => b.getAttribute("aria-label"));
    expect(names()).toEqual(["Play Jazz FM", "Play Jazz", "Play A Jazz station"]);
    await act(() => button("Relevance").click());
    expect(names()).toEqual(["Play Jazz FM", "Play A Jazz station", "Play Jazz"]);
  });

  it("searches all stations when the published catalog no longer has a bookmarked collection", async () => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json(catalog))
      .mockResolvedValueOnce(Response.json({ stations: [directoryStation(1, "Remote Jazz")] })));
    await render("/radio?browse=missing");
    await waitForText("Jazz FM");
    vi.useFakeTimers();
    await act(() => setFilter("jazz"));
    await advance(500);
    expect(stage().textContent).toContain("Remote Jazz");
  });

  it("keeps collection searches local", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json({ ...catalog,
      collections: [{ id: "after-hours", name: "After Hours", description: "Late listening", station_ids: ["jazz-fm"] }],
    }));
    vi.stubGlobal("fetch", request);
    await render("/radio?browse=after-hours");
    await waitForText("After Hours");
    vi.useFakeTimers();
    await act(() => setFilter("jazz"));
    await advance(500);
    expect(request).toHaveBeenCalledTimes(1);
  });

  it("loads saved and recent directory metadata without the catalog and keeps a pending save visible on home", async () => {
    const saved = directoryStation(1, "Saved station");
    const recent = directoryStation(2, "Recent station");
    const next = directoryStation(3, "Next station");
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: [saved.id], recent: [recent.id], stations: [saved, recent] });
    let respond!: (res: Response) => void;
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockResolvedValueOnce(Response.json({ stations: [next] }))
      .mockImplementationOnce(() => new Promise(resolve => { respond = resolve; }));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await waitForText("Could not load the radio catalog");
    await waitForText("Saved station");
    await act(() => button("Recent").click());
    expect(stage().textContent).toContain("Recent station");
    await act(() => setFilter("Next"));
    await waitForText("Next station");
    await act(() => stationButton("Add Next station to favorites").click());
    expect(request).toHaveBeenLastCalledWith(`/api/v1/radio/favorites/${next.id}`, expect.objectContaining({ method: "PUT" }));
    await act(() => button("Radio home").click());
    await waitForText("Next station");
    expect(stationButton("Remove Next station from favorites").getAttribute("aria-busy")).toBe("true");
    await act(() => respond(Response.json({ favorites: [next.id, saved.id], recent: [recent.id] })));
    await vi.waitFor(() => expect(stationButton("Remove Next station from favorites").getAttribute("aria-busy")).toBe("false"));
  });

  it("resolves a saved directory ID to one curated preset and shares its favorite state with the player", async () => {
    const alias = directoryStation(8, "Alternate name");
    const jazz = catalog.stations[0];
    const track: Track = {
      id: "radio:jazz-fm", source: "radio", title: "Jazz FM", artist: "", album: "", durationSec: 0, mime: "audio/mpeg", ext: "",
    };
    const zone: ZoneSnapshot = { ...makeZone("uuid:den", "Den"), state: "playing", currentTrack: track };
    saveZoneId(zone.zoneId);
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: [alias.id], recent: [], stations: [alias] });
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json({ ...catalog, stations: [
      { ...jazz, radiobrowser: [{ ...jazz.radiobrowser[0], stationuuid: alias.id.slice(3) }] },
    ] })).mockResolvedValueOnce(Response.json({ favorites: [], recent: [] }));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await act(() => events.onZonesUpdated?.({ zones: [zone] }));
    await waitForText("Jazz FM");
    expect(stage().querySelector('[aria-label="Your stations"]')?.textContent).toContain("Jazz FM");
    expect(stage().textContent).not.toContain(alias.name);
    const player = container.querySelector<HTMLButtonElement>('footer [aria-label="Remove Jazz FM from favorites"]')!;
    await act(() => player.click());
    expect(request).toHaveBeenLastCalledWith(`/api/v1/radio/favorites/${alias.id}`, expect.objectContaining({ method: "DELETE" }));
  });

  it("plays a cold-loaded directory station by ID and removes it using the existing favorite API", async () => {
    const station = directoryStation(4, "Cloud radio");
    const zone = makeZone("uuid:den", "Den");
    saveZoneId(zone.zoneId);
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: [station.id], recent: [], stations: [station] });
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json(catalog))
      .mockResolvedValueOnce(Response.json(zone)).mockResolvedValueOnce(Response.json({ favorites: [], recent: [] }));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await act(() => events.onZonesUpdated?.({ zones: [zone] }));
    await waitForText("Cloud radio");
    await act(() => stationButton("Play Cloud radio").click());
    expect(request).toHaveBeenLastCalledWith("/api/v1/zones/uuid%3Aden/queue", expect.objectContaining({
      method: "PUT", body: JSON.stringify({ source: { type: "radio", stationId: station.id }, startIndex: 0 }),
    }));
    await act(() => stationButton("Remove Cloud radio from favorites").click());
    expect(request).toHaveBeenLastCalledWith(`/api/v1/radio/favorites/${station.id}`, expect.objectContaining({ method: "DELETE" }));
    await vi.waitFor(() => expect(stage().textContent).not.toContain("Cloud radio"));
  });

  it("queries only the chosen country when there is no region or coordinate estimate", async () => {
    saveArea(readGeoIp({ country_code: "CA" }));
    const request = vi.fn<typeof fetch>().mockImplementation(async url => Response.json(
      url === "/api/v1/radio/catalog" ? catalog : { stations: [{ ...directoryStation(1, "Northern radio"), countryCode: "CA" }] },
    ));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await waitForText("Northern radio");
    expect(request.mock.calls.map(([url]) => url)).toEqual(["/api/v1/radio/catalog", "/api/v1/radio/directory?country=CA"]);
    expect(stage().textContent).toContain("From Canada");
  });

  it("uses exact opted-in coordinates through Tacet, ranks by distance then popularity and excludes distant rows", async () => {
    const latitude = 37.77491234, longitude = -122.41945678;
    saveArea(readGeoIp({ country_code: "US", city: "San Francisco", region: "California", latitude, longitude, accuracy_radius: 1 }));
    const rows = Array.from({ length: 8 }, (_, i) => ({ ...directoryStation(i, `Station ${i}`),
      lat: latitude + (i === 7 ? 2 : i === 6 ? 0 : 0.1), lon: longitude, votes: i % 2, clicks: i,
    }));
    const request = vi.fn<typeof fetch>().mockImplementation(async url => Response.json(
      url === "/api/v1/radio/catalog" ? catalog : { stations: rows },
    ));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await waitForText("Station 6");
    expect(request).toHaveBeenCalledWith(`/api/v1/radio/directory?lat=${latitude}&lon=${longitude}&radiusKm=80`, expect.anything());
    expect(request).toHaveBeenCalledTimes(2);
    const local = () => [...stage().querySelectorAll('.radio-local [aria-label^="Play "]')].map(el => el.getAttribute("aria-label"));
    expect(local()).toEqual([6, 5, 3, 1, 4, 2].map(i => `Play Station ${i}`));
    await act(() => button("See more").click());
    expect(local()).toHaveLength(7);
    expect(stage().textContent).not.toContain("Station 7");
  });

  it("falls back to an honestly labeled region only after an empty nearby search", async () => {
    saveArea(readGeoIp({ country_code: "US", region: "California", city: "Oakland", latitude: 37.8, longitude: -122.2, accuracy_radius: 5 }));
    const request = vi.fn<typeof fetch>().mockImplementation(async url => {
      if (url === "/api/v1/radio/catalog") return Response.json(catalog);
      const station = { ...directoryStation(1, "California station"), countryCode: "US", region: "California", lat: 34, lon: -118 };
      return Response.json({ stations: String(url).includes("region=") ? [station] : [] });
    });
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await waitForText("California station");
    expect(request.mock.calls[2][0]).toBe("/api/v1/radio/directory?country=US&region=California");
    expect(stage().textContent).toContain("From California");
    expect(stage().textContent).not.toContain("Around Oakland");
    expect(stage().querySelectorAll(".radio-local li")).toHaveLength(1);
  });
});
