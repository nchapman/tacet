// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "@/App";
import { tacetClient, type EventHandlers } from "@/api/client";
import { readGeoIp, saveArea } from "@/lib/radio/location";
import type { RadioHomeResponse, RadioStation, RadioStationsResponse, Track, ZoneSnapshot } from "@/api/types";
import { saveZoneId, useTacet } from "@/hooks/useTacet";

// Skip local audio setup, but exercise real zone selection and playback actions.
vi.mock("@/hooks/useLocalPlayer", () => ({
  useLocalPlayer: () => ({
    browserPlayer: { enabled: false, needsUnlock: false },
    nativePlayer: {},
    tacet: useTacet(),
  }),
}));

const jazz: RadioStation = {
  id: "jazz-fm", name: "Jazz FM", countryCode: "FR", genres: ["Jazz"], region: "", languages: ["french"],
  homepage: "https://example.com/jazz", aliases: ["rb-jazz"],
};
const folk: RadioStation = {
  id: "public-fm", name: "Public FM", countryCode: "", genres: ["Folk"], region: "", languages: [],
  homepage: "javascript:alert(1)", aliases: [],
};
const home: RadioHomeResponse = {
  stationCount: 2, featured: [], world: [jazz, folk], collections: [], popularGenres: ["Jazz", "Folk"],
  filters: { genres: ["Folk", "Jazz"], countries: ["FR"], languages: ["french"] },
};
const collection = { id: "slow", name: "Slow Hours", description: "Late listening", stationCount: 2 };

function page(stations: RadioStation[], overrides: Partial<RadioStationsResponse> = {}): RadioStationsResponse {
  return { stations, total: stations.length, offset: 0, limit: 36, directoryUnavailable: false, filters: home.filters, ...overrides };
}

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
      id: "radio:rb-cbc", source: "radio", title: "CBC Radio 1 Toronto", artist: "", album: "Internet Radio", artworkColors: ["#02909C", "#BEC24A"],
      durationSec: 0, mime: "audio/mpeg", ext: "",
    };
    const zone = { ...makeZone("uuid:den", "Den"), state: "playing", currentTrack: track } satisfies ZoneSnapshot;
    saveZoneId(zone.zoneId);
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(home)));
    await render("/radio?player=1");
    const update = (currentTrack: Track) => act(() => events.onZonesUpdated?.({ zones: [{ ...zone, currentTrack }] }));
    await update(track);
    const surfaces = [container.querySelector("footer")!,
      [...container.querySelectorAll("button")].find(el => el.textContent?.includes("· Den"))!,
      container.querySelector('[role="dialog"][aria-label="Now Playing"]')!];
    const marks = () => surfaces.map(el => el.querySelector(".radio-mark")?.textContent);
    expect(marks()).toEqual(["CBC", "CBC", "CBC"]);
    for (const el of surfaces) expect(el.querySelector<HTMLElement>(".radio-mark")?.style.backgroundColor).toBe("rgb(2, 144, 156)");
    await update({ ...track, artworkUrl: "/cbc.png" });
    expect(marks()).toEqual([undefined, undefined, undefined]);
    await act(() => {
      for (const el of surfaces) el.querySelector('img[src$="/cbc.png"]')!.dispatchEvent(new Event("error"));
    });
    expect(marks()).toEqual(["CBC", "CBC", "CBC"]);
    for (const el of surfaces) expect(el.querySelector<HTMLElement>(".radio-mark")?.style.backgroundColor).toBe("rgb(2, 144, 156)");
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
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(home)));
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
    const stations = names.map((name, i) => ({ ...jazz, id: `station-${i}`, name }));
    vi.spyOn(tacetClient, "getRadioStations").mockResolvedValue(page(stations));
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(home)));
    await render("/radio?browse=all");
    await waitForText("WNCW 88.7");
    const marks = names.map(name => stationButton(`Play ${name}`).querySelector(".radio-mark")?.textContent);
    expect(marks).toEqual(["WNCW", "Dublab", "BF", "東京放送", "𐐀M", "FM"]);
  });

  it("renders only the featured and world picks returned by home", async () => {
    const stations = Array.from({ length: 9 }, (_, i) => ({ ...folk, id: `s-${i}`, name: `Station ${i}`,
      description: `Music ${i}` }));
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...home, stationCount: 5000,
      featured: stations.slice(6), world: stations.slice(0, 6) })));
    await render("/radio");
    await waitForText("On the dial");
    const picks = stage().querySelector('section[aria-label="On the dial"]')!;
    expect(picks.querySelectorAll(".radio-poster")).toHaveLength(3);
    expect(picks.textContent).toContain("Music 6");
    expect(button("Browse 5000 stations")).toBeTruthy();
    expect(stage().querySelectorAll(".radio-local li")).toHaveLength(6);
    expect(stage().textContent).not.toContain("Collections");
  });

  it("uses genres and collection IDs for illustrations without rearranging either rail", async () => {
    const metal = { ...jazz, name: "The Pit", id: "pit", genres: ["Metal"], artworkColors: ["#00FF00"] };
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue({
      ...home, featured: [metal, folk, jazz], world: [],
      collections: [{ ...collection, id: "late-night-jazz" }, { ...collection, id: "classic-rock", name: "Road Trip" }],
    });
    await render("/radio");
    await waitForText("On the dial");
    const motifs = (rail: string) => Array.from(stage().querySelectorAll(`section[aria-label="${rail}"] svg[data-motif]`),
      el => el.getAttribute("data-motif"));
    expect(plays()).toEqual(["Play The Pit", "Play Public FM", "Play Jazz FM"]);
    expect(motifs("On the dial")).toEqual(["amp", "dawn", "keys"]);
    expect(motifs("Collections")).toEqual(["keys", "amp"]);
    expect(stage().querySelector(".radio-poster svg circle")?.getAttribute("fill")).toMatch(/^hsl\(120 /);
  });

  it("refreshes the public shelves at the next UTC day without requesting station pages", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-12-11T23:59:59.000Z"));
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json({ ...home, world: [jazz] }))
      .mockResolvedValueOnce(Response.json({ ...home, world: [folk] }));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await advance(10);
    expect(plays()).toEqual(["Play Jazz FM"]);
    await advance(1100);
    await advance(10);
    expect(plays()).toEqual(["Play Public FM"]);
    expect(request.mock.calls.map(([url]) => url)).toEqual(["/api/v1/radio/home", "/api/v1/radio/home"]);
  });

  it("colors the featured illustration and generated station mark from the same station", async () => {
    const branded = { ...jazz, artworkColors: ["#FFFFFF", "#FF0000", "#000000"] };
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue({ ...home, featured: [branded], world: [branded] });
    await render("/radio");
    await waitForText("On the dial");
    const mark = stage().querySelector<HTMLElement>(".radio-mark")!;
    expect(mark.style.backgroundColor).toBe("rgb(255, 0, 0)");
    expect(mark.style.color).toBe("rgb(0, 0, 0)");
    expect(stage().querySelector(".radio-poster svg rect")?.getAttribute("fill")).toMatch(/^hsl\(0 /);
  });

  it.each([
    { colors: ["#000000", "#E3E3E3", "#747374"], highlight: /^hsl\(0 0% / },
    { colors: ["#FF0000", "#0066CC"], highlight: /^hsl\(210 / },
  ])("keeps illustrated highlights faithful to the palette $colors", async ({ colors, highlight }) => {
    const station = { ...jazz, genres: ["Soul"], artworkColors: colors };
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue({ ...home, featured: [station] });
    await render("/radio");
    await waitForText("On the dial");
    const stripes = stage().querySelectorAll(".radio-poster svg path[stroke]");
    expect(stripes[1].getAttribute("stroke")).toMatch(highlight);
  });

  it("uses server artwork, ordered collections, all sounds and secondary aliases after home warms the library", async () => {
    const artworkUrl = `/api/v1/radio/artwork/${"a".repeat(64)}.png`;
    const station = { ...jazz, genres: ["Jazz", "Soul"], aliases: ["rb-one", "rb-two"], artworkUrl };
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValueOnce({ favorites: ["rb-two"], recent: [] })
      .mockResolvedValue({ favorites: ["rb-two"], recent: [], stations: [station] });
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...home, collections: [collection],
      filters: { ...home.filters, genres: ["Folk", "Jazz", "Soul"] } })));
    vi.spyOn(tacetClient, "getRadioStations").mockResolvedValue(page([folk, station], { collection }));
    await render("/radio");
    await waitForText("Slow Hours");
    await waitForText("Your stations");
    expect(stage().querySelector('section[aria-label="Your stations"]')?.textContent).toContain("Jazz FM");
    await act(() => button("All genres").click());
    expect(button("Soul")).toBeTruthy();
    await act(() => [...stage().querySelectorAll("button")].find(el => el.textContent?.includes("Slow Hours"))!.click());
    await waitForText("Jazz, Soul · France");
    expect(stage().textContent).toContain("Late listening");
    expect(stage().textContent!.indexOf("Public FM")).toBeLessThan(stage().textContent!.indexOf("Jazz FM"));
    expect(stationButton("Remove Jazz FM from favorites")).toBeTruthy();
    expect(stationButton("Play Jazz FM").querySelector("img")?.getAttribute("src")).toBe(artworkUrl);
  });

  it("opens a direct link and asks the server for pages without fetching streams", async () => {
    let respond!: (res: Response) => void;
    const fetchMock = vi.fn<typeof fetch>().mockImplementation(() => new Promise((resolve) => { respond = resolve; }));
    const getStations = vi.spyOn(tacetClient, "getRadioStations").mockResolvedValue(page([jazz, folk]));
    vi.stubGlobal("fetch", fetchMock);
    await render("/radio");
    expect(sidebar().getAttribute("aria-current")).toBe("page");
    expect(stage().querySelector("h1")?.textContent).toBe("Radio");
    expect(stage().textContent).toContain("Loading radio catalog");
    expect(fetchMock).toHaveBeenCalledWith("/api/v1/radio/home", expect.objectContaining({ signal: expect.any(AbortSignal) }));
    await act(() => respond(Response.json(home)));
    await waitForText("Jazz FM");
    expect(stage().textContent).toContain("Around the world");
    expect(getStations).not.toHaveBeenCalled();
    await act(() => button("All stations").click());
    await waitForText("2 stations");
    expect(stage().textContent).toContain("Jazz · France");
    const links = [...stage().querySelectorAll("a")];
    expect(links.map((link) => link.href)).toEqual([
      "https://example.com/jazz", "https://github.com/nchapman/tacet-radio",
      "https://creativecommons.org/licenses/by/4.0/", "https://www.radio-browser.info/",
    ]);
    expect(links[0].rel).toBe("noopener noreferrer");
    expect(stage().textContent).toContain("Choose a playback device in the player bar");
    expect(stationButton("Play Jazz FM").disabled).toBe(true);
    await act(() => stationButton("Play Jazz FM").click());
    getStations.mockResolvedValue(page([jazz]));
    await act(() => setFilter("  JAZZ france  "));
    await waitForText("1 station");
    expect(getStations.mock.lastCall?.[0]).toMatchObject({ query: "JAZZ france", limit: 36, offset: 0 });
    expect(stage().textContent).not.toContain("Public FM");
    getStations.mockResolvedValue(page([]));
    await act(() => setGenre("Folk"));
    await waitForText("No stations match your filters.");
    getStations.mockResolvedValue(page([jazz, folk]));
    await act(() => button("Clear filters").click());
    await waitForText("Public FM");
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("keeps the country and language constraints when adding a genre to a home search", async () => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(home)));
    const request = vi.spyOn(tacetClient, "getRadioStations").mockResolvedValue(page([jazz]));
    await render("/radio");
    await waitForText("Around the world");
    await act(() => setFilter("fm"));
    for (const [label, value] of [["Country", "FR"], ["Language", "french"]]) {
      const select = stage().querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`)!;
      await act(() => {
        select.value = value;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
    }
    await act(() => setGenre("Folk"));
    expect(request.mock.lastCall?.[0]).toMatchObject({ country: "FR", language: "french", genre: "Folk", query: "fm" });
    await act(() => button("Clear filters").click());
    expect(request.mock.lastCall?.[0]).toMatchObject({ country: "", language: "", genre: "", query: "" });
  });

  it("refreshes presets when another controller saves or a delayed start is confirmed", async () => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json(home)));
    await render("/radio");
    await waitForText("Jazz FM");
    expect(stage().textContent).not.toContain("Your stations");
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: ["public-fm", "retired"], recent: ["jazz-fm"], stations: [jazz, folk] });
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
      id: "legacy-id", externalId: "jazz-fm", source: "radio", title: "Jazz FM", artist: "", album: "", durationSec: 0,
      mime: "audio/mpeg", ext: ".mp3",
    };
    const kitchen: ZoneSnapshot = { ...makeZone("uuid:kitchen", "Kitchen"), state: "playing", currentTrack: track };
    const den = makeZone("uuid:den", "Den");
    saveZoneId(den.zoneId);
    let respond!: (response: Response) => void;
    const queuePath = "/api/v1/zones/uuid%3Aden/queue";
    const fetchMock = vi.fn<typeof fetch>().mockImplementation((url) => {
      if (url === "/api/v1/radio/home") return Promise.resolve(Response.json(home));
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
      .mockResolvedValueOnce(Response.json(home))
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
      .mockResolvedValueOnce(Response.json({ ...home, stationCount: 0, world: [] }));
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
      url === "/api/v1/radio/home" ? home : { items: [], mixes: [] },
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

function directoryStation(n: number, name: string): RadioStation {
  return {
    id: `rb-00000000-0000-4000-8000-${String(n).padStart(12, "0")}`, name, countryCode: "", region: "",
    genres: [], languages: [], aliases: [],
  };
}

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const plays = () => [...stage().querySelectorAll('li button[aria-label^="Play "]')].map(b => b.getAttribute("aria-label"));

describe("Radio Browser", () => {
  it("loads saved and recent directory metadata without the catalog and keeps a pending save visible on home", async () => {
    const saved = directoryStation(1, "Saved station");
    const recent = directoryStation(2, "Recent station");
    const next = directoryStation(3, "Next station");
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: [saved.id], recent: [recent.id], stations: [saved, recent] });
    let respond!: (res: Response) => void;
    vi.spyOn(tacetClient, "getRadioStations").mockImplementation(async params => page(params?.includeDirectory ? [next] : []));
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(new Response(null, { status: 502 }))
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
    const track: Track = {
      id: "radio:jazz-fm", source: "radio", title: "Jazz FM", artist: "", album: "", durationSec: 0, mime: "audio/mpeg", ext: "",
    };
    const zone: ZoneSnapshot = { ...makeZone("uuid:den", "Den"), state: "playing", currentTrack: track };
    saveZoneId(zone.zoneId);
    const station = { ...jazz, aliases: [alias.id] };
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: [alias.id], recent: [], stations: [station] });
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json({ ...home, world: [station] }))
      .mockResolvedValueOnce(Response.json({ favorites: [], recent: [] }));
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
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json(home))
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

  it("debounces only eligible live searches, aborts stale pages and replaces local results in server order", async () => {
    const remote = { ...directoryStation(2, "A Jazz station"), homepage: "javascript:alert(1)", artworkUrl: "//example.com/art" };
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    let finish!: (page: RadioStationsResponse) => void;
    const request = vi.spyOn(tacetClient, "getRadioStations").mockImplementation(async params => {
      if (!params?.includeDirectory) return page([jazz]);
      if (params.query === "jaz") return new Promise(resolve => { finish = resolve; });
      if (params.query === "france") return page([jazz], { directoryUnavailable: true });
      return page([remote, jazz], { filters: { ...home.filters, countries: ["FR", "CA"] } });
    });
    await render("/radio?browse=all");
    await waitForText("Jazz FM");
    vi.useFakeTimers();
    const live = () => request.mock.calls.filter(([params]) => params?.includeDirectory);
    for (const value of ["", " j ", "x".repeat(121), "x".repeat(550)]) {
      await act(() => setFilter(value));
      await advance(500);
    }
    expect(request.mock.lastCall?.[0]?.query).toHaveLength(512);
    await act(() => setFilter("ja"));
    await advance(200);
    await act(() => setFilter("jaz"));
    await advance(299);
    expect(live()).toHaveLength(0);
    expect(plays()).toEqual(["Play Jazz FM"]);
    expect(stage().textContent).toContain("Searching Radio Browser");
    await advance(1);
    const signal = live()[0][1]!.signal!;
    expect(signal.aborted).toBe(false);
    expect(plays()).toEqual(["Play Jazz FM"]);
    await act(() => setFilter(" Jazz  "));
    expect(signal.aborted).toBe(true);
    await advance(300);
    await advance(10);
    expect(live()[1][0]).toMatchObject({ query: "Jazz", sort: "relevance", offset: 0, limit: 36 });
    expect(plays()).toEqual(["Play A Jazz station", "Play Jazz FM"]);
    expect(stage().querySelector('[aria-label="A Jazz station website"]')).toBeNull();
    expect(stationButton("Play A Jazz station").querySelector("img")).toBeNull();
    expect(stage().querySelector('option[value="CA"]')?.textContent).toBe("Canada");
    await act(() => finish(page([folk])));
    await advance(10);
    expect(plays()).toEqual(["Play A Jazz station", "Play Jazz FM"]);
    await act(() => setFilter("france"));
    await advance(10);
    expect(plays()).toEqual(["Play Jazz FM"]);
    await advance(300);
    await advance(10);
    expect(stage().textContent).toContain("Radio Browser is unavailable");
    expect(plays()).toEqual(["Play Jazz FM"]);
  });

  it("uses server offsets for more stations, retries a failed page and resets the list when sorted", async () => {
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    const rows = Array.from({ length: 36 }, (_, i) => directoryStation(i, `Station ${i}`));
    const request = vi.spyOn(tacetClient, "getRadioStations")
      .mockResolvedValueOnce(page(rows, { total: 37 }))
      .mockRejectedValueOnce(new Error("unavailable"))
      .mockResolvedValueOnce(page([folk], { offset: 36, total: 37 }))
      .mockResolvedValueOnce(page([jazz]));
    await render("/radio?browse=all");
    await waitForText("36 of 37 stations");
    expect(plays()).toHaveLength(36);
    await act(() => button("Show more stations").click());
    await waitForText("Could not load stations");
    expect(plays()).toHaveLength(36);
    await act(() => button("Retry").click());
    await waitForText("Public FM");
    expect(plays()).toHaveLength(37);
    expect(button("Show more stations")).toBeUndefined();
    await act(() => button("A–Z").click());
    await waitForText("Jazz FM");
    expect(plays()).toEqual(["Play Jazz FM"]);
    expect(request.mock.calls.map(([p]) => [p?.offset, p?.limit, p?.sort, p?.includeDirectory])).toEqual([
      [0, 36, "relevance", undefined], [36, 36, "relevance", undefined], [36, 36, "relevance", undefined], [0, 36, "desc", undefined],
    ]);
  });

  it("passes the chosen sort to live search and never reorders the response", async () => {
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    const remote = directoryStation(1, "A Jazz station");
    const request = vi.spyOn(tacetClient, "getRadioStations").mockImplementation(async params =>
      page(!params?.includeDirectory ? [jazz] : params.sort === "asc" ? [remote, jazz] : [jazz, remote]));
    await render("/radio");
    await waitForText("Jazz FM");
    await act(() => setFilter("Jazz"));
    await waitForText("A Jazz station");
    expect(plays()).toEqual(["Play Jazz FM", "Play A Jazz station"]);
    await act(() => button("Relevance").click());
    await waitForText("A Jazz station");
    expect(request.mock.lastCall?.[0]).toMatchObject({ query: "Jazz", sort: "asc", includeDirectory: true });
    expect(plays()).toEqual(["Play A Jazz station", "Play Jazz FM"]);
  });

  it.each([true, false])("waits for home before searching a bookmarked collection (still published: %s)", async published => {
    let ready!: (data: RadioHomeResponse) => void;
    vi.spyOn(tacetClient, "getRadioHome").mockImplementation(() => new Promise(resolve => { ready = resolve; }));
    const request = vi.spyOn(tacetClient, "getRadioStations").mockResolvedValue(page([jazz]));
    await render("/radio?browse=slow");
    vi.useFakeTimers();
    await act(() => setFilter("jazz"));
    await advance(500);
    expect(request).not.toHaveBeenCalled();
    await act(() => ready({ ...home, collections: published ? [collection] : [] }));
    await advance(10);
    await advance(500);
    expect(request.mock.calls.map(([p]) => [p?.collection, p?.query, p?.sort, p?.includeDirectory])).toEqual(published ? [
      ["slow", "jazz", undefined, undefined],
    ] : [[undefined, "", "relevance", undefined]]);
    expect(plays()).toEqual(["Play Jazz FM"]);
  });

  it("does not publish a private filter when a refresh drops its collection", async () => {
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValueOnce({ ...home, collections: [collection] }).mockResolvedValue(home);
    const request = vi.spyOn(tacetClient, "getRadioStations").mockResolvedValue(page([jazz]));
    await render("/radio?browse=slow");
    await waitForText("Slow Hours");
    vi.useFakeTimers();
    await act(() => setFilter("private filter"));
    await advance(10);
    await act(() => client.invalidateQueries({ queryKey: ["radio", "home"] }));
    await advance(10);
    await advance(500);
    expect(request.mock.calls.some(([p]) => p?.query === "private filter" && !p.collection)).toBe(false);
  });

  it("does not reuse a private collection search after navigating directly to radio home", async () => {
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue({ ...home, collections: [collection] });
    const request = vi.spyOn(tacetClient, "getRadioStations").mockResolvedValue(page([jazz]));
    await render("/radio?browse=slow");
    await waitForText("Slow Hours");
    vi.useFakeTimers();
    await act(() => setFilter("collection filter"));
    await advance(10);
    stage().querySelector<HTMLElement>("[data-scroll-stage]")!.scrollTo = vi.fn();
    await act(() => sidebar().click());
    await advance(500);
    expect(request.mock.calls.every(([params]) => params?.collection === "slow")).toBe(true);
    expect(stage().textContent).toContain("Around the world");
  });

  it("refreshes partial listings when the catalog recovers", async () => {
    vi.spyOn(tacetClient, "getRadioHome").mockRejectedValueOnce(new Error("offline")).mockResolvedValue(home);
    vi.spyOn(tacetClient, "getRadioStations").mockResolvedValueOnce(page([])).mockResolvedValue(page([jazz]));
    await render("/radio?browse=all");
    await waitForText("No stations match");
    await act(() => button("Retry").click());
    await waitForText("Jazz FM");
  });

  it("drops a directory-only favorite from plain browsing after removal", async () => {
    const saved = directoryStation(1, "Saved station");
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    vi.mocked(tacetClient.getRadioLibrary).mockResolvedValue({ favorites: [saved.id], recent: [], stations: [saved] });
    vi.spyOn(tacetClient, "setRadioFavorite").mockResolvedValue({ favorites: [], recent: [] });
    vi.spyOn(tacetClient, "getRadioStations").mockResolvedValueOnce(page([saved])).mockResolvedValue(page([]));
    await render("/radio?browse=all");
    await waitForText("Saved station");
    await act(() => stationButton("Remove Saved station from favorites").click());
    await waitForText("No stations match");
  });

  it.each([true, false])("restarts live search pagination when directoryUnavailable becomes %s", async directoryUnavailable => {
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    const rows = Array.from({ length: 36 }, (_, i) => directoryStation(i, `Station ${i}`));
    const request = vi.spyOn(tacetClient, "getRadioStations")
      .mockResolvedValueOnce(page([folk])) // local search before debounce
      .mockResolvedValueOnce(page(rows, { total: 37, directoryUnavailable: !directoryUnavailable }))
      .mockResolvedValueOnce(page([rows[35]], { offset: 36, total: 37, directoryUnavailable }))
      .mockResolvedValue(page([jazz, rows[35]], { directoryUnavailable }));
    await render("/radio");
    await waitForText("Jazz FM");
    await act(() => setFilter("Station"));
    await waitForText("36 of 37 stations");
    await act(() => button("Show more stations").click());
    await vi.waitFor(() => expect(plays()).toEqual(["Play Jazz FM", "Play Station 35"]));
    expect(request.mock.calls.filter(([p]) => p?.includeDirectory).map(([p]) => p?.offset)).toEqual([0, 36, 0]);
    expect(stage().textContent?.includes("Radio Browser is unavailable")).toBe(directoryUnavailable);
  });

  it.each([true, false])("restarts same-level nearby pagination when directoryUnavailable becomes %s", async directoryUnavailable => {
    saveArea(readGeoIp({ country_code: "CA" }));
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    const rows = Array.from({ length: 6 }, (_, i) => directoryStation(i, `Station ${i}`));
    const request = vi.spyOn(tacetClient, "getRadioNearby")
      .mockResolvedValueOnce({ ...page(rows, { limit: 6, total: 7, directoryUnavailable: !directoryUnavailable }), level: "country" })
      .mockResolvedValueOnce({ ...page([rows[5]], { offset: 6, total: 7, directoryUnavailable }), level: "country" })
      .mockResolvedValue({ ...page([jazz, rows[5]], { limit: 6, directoryUnavailable }), level: "country" });
    await render("/radio");
    await waitForText("Station 0");
    await act(() => button("See more").click());
    await vi.waitFor(() => expect(plays()).toEqual(["Play Jazz FM", "Play Station 5"]));
    expect(request.mock.calls.map(([params]) => params.offset)).toEqual([0, 6, 0]);
    expect(stage().textContent?.includes("Radio Browser is unavailable")).toBe(directoryUnavailable);
  });

  it("restarts nearby pagination when the directory recovers with a different shelf", async () => {
    saveArea(readGeoIp({ country_code: "US", city: "Oakland", latitude: 37.8, longitude: -122.2, accuracy_radius: 5 }));
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    const national = Array.from({ length: 6 }, (_, i) => directoryStation(i, `National ${i}`));
    const request = vi.spyOn(tacetClient, "getRadioNearby")
      .mockResolvedValueOnce({ ...page(national, { limit: 6, total: 10 }), level: "country", directoryUnavailable: true })
      .mockResolvedValueOnce({ ...page([], { offset: 6, total: 1 }), level: "nearby", maxDistanceKm: 5 })
      .mockResolvedValue({ ...page([directoryStation(10, "Local station")]), level: "nearby", maxDistanceKm: 5 });
    await render("/radio");
    await waitForText("National 0");
    await act(() => button("See more").click());
    await waitForText("Local station");
    expect(plays()).toEqual(["Play Local station"]);
    expect(request.mock.calls.map(([params]) => params.offset)).toEqual([0, 6, 0]);
    expect(stage().textContent).toContain("Around Oakland");
  });

  it("queries only the chosen country when there is no region or coordinate estimate", async () => {
    saveArea(readGeoIp({ country_code: "CA" }));
    const request = vi.fn<typeof fetch>().mockImplementation(async url => Response.json(
      url === "/api/v1/radio/home" ? home : { ...page([directoryStation(1, "Northern radio")]), level: "country" },
    ));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await waitForText("Northern radio");
    expect(request.mock.calls.map(([url]) => url)).toEqual(expect.arrayContaining([
      "/api/v1/radio/home", "/api/v1/radio/nearby?country=CA&offset=0&limit=6&includeDirectory=true",
    ]));
    expect(request).toHaveBeenCalledTimes(2);
    expect(stage().textContent).toContain("From Canada");
  });

  it("sends only opted-in area fields, paginates nearby in server order and keeps accuracy local", async () => {
    const latitude = 37.77491234, longitude = -122.41945678;
    saveArea(readGeoIp({ country_code: "US", city: "San Francisco", region: "California", latitude, longitude, accuracy_radius: 10 }));
    const rows = Array.from({ length: 7 }, (_, i) => directoryStation(i, `Station ${6 - i}`));
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    const request = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ ...page(rows.slice(0, 6), { limit: 6, total: 7 }), level: "nearby", maxDistanceKm: 40 }))
      .mockResolvedValueOnce(Response.json({ ...page(rows.slice(6), { offset: 6, total: 7 }), level: "nearby", maxDistanceKm: 79 }));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await waitForText("Station 6");
    const path = `/api/v1/radio/nearby?lat=${latitude}&lon=${longitude}&country=US&region=California`;
    expect(request).toHaveBeenCalledWith(`${path}&offset=0&limit=6&includeDirectory=true`, expect.anything());
    expect(plays()).toEqual([6, 5, 4, 3, 2, 1].map(i => `Play Station ${i}`));
    expect(stage().textContent).toContain("Around San Francisco");
    await act(() => button("See more").click());
    await waitForText("Station 0");
    expect(request).toHaveBeenLastCalledWith(`${path}&offset=6&limit=36&includeDirectory=true`, expect.anything());
    expect(plays()).toHaveLength(7);
    expect(stage().textContent).toContain("Near the estimated location");
    await act(() => button("Show fewer").click());
    expect(plays()).toHaveLength(6);
    expect(request).toHaveBeenCalledTimes(2);
  });

  it("aborts an expired area lookup and returns to the world shelf without showing stale stations", async () => {
    vi.useFakeTimers();
    saveArea({ ...readGeoIp({ country_code: "US", latitude: 40, longitude: -120 }), expires: Date.now() + 1000 });
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    let finish!: (response: Response) => void;
    const request = vi.fn<typeof fetch>().mockImplementation(() => new Promise(resolve => { finish = resolve; }));
    vi.stubGlobal("fetch", request);
    await render("/radio");
    await advance(10);
    expect(plays()).toEqual([]);
    const signal = request.mock.calls[0][1]!.signal!;
    expect(signal.aborted).toBe(false);
    await advance(1100);
    expect(signal.aborted).toBe(true);
    await act(() => finish(Response.json({ ...page([directoryStation(1, "Old station")]), level: "nearby" })));
    await advance(10);
    expect(plays()).toEqual(["Play Jazz FM", "Play Public FM"]);
    expect(stage().textContent).toContain("Around the world");
  });

  it("uses the fallback level from a single nearby request and shows local results during directory outages", async () => {
    saveArea(readGeoIp({ country_code: "US", region: "California", city: "Oakland", latitude: 37.8, longitude: -122.2, accuracy_radius: 5 }));
    vi.spyOn(tacetClient, "getRadioHome").mockResolvedValue(home);
    const request = vi.spyOn(tacetClient, "getRadioNearby").mockResolvedValue({
      ...page([directoryStation(1, "California station")]), level: "region", directoryUnavailable: true,
    });
    await render("/radio");
    await waitForText("California station");
    expect(request).toHaveBeenCalledTimes(1);
    expect(stage().textContent).toContain("From California");
    expect(stage().textContent).not.toContain("Around Oakland");
    expect(stage().textContent).toContain("Radio Browser is unavailable");
  });
});
