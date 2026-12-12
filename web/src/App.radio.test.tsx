// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "@/App";
import { tacetClient, type EventHandlers } from "@/api/client";
import type { RadioCatalog, Track, ZoneSnapshot } from "@/api/types";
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
const variantUrl = "https://example.com/high.m3u8";
const catalog: RadioCatalog = {
  schema_version: 3,
  generated_at: "2026-12-11T02:11:10+00:00",
  sources: [],
  station_count: 2,
  stations: [
    {
      id: "jazz-fm", name: "Jazz FM", genre: "Jazz", homepage: "https://example.com/jazz", artwork: null,
      urls: [stream],
      streams: [{ url: stream, format: "audio", content_type: "audio/mpeg", codec: "mp3", bitrate: 128, bitrate_source: "icy-br" }],
      radiobrowser: {
        stationuuid: "jazz", codec: "MP3", bitrate: 128, country: "France", language: null,
        lastcheckok: true, lastchecktime: "2026-12-11T00:00:00Z",
      },
    },
    {
      id: "public-fm", name: "Public FM", genre: "Public Radio", homepage: "javascript:alert(1)", artwork: null,
      urls: [hlsStream],
      streams: [{ url: hlsStream, format: "hls", content_type: null, renditions: [
        { url: variantUrl, bandwidth_kbps: 320, codecs: "mp4a.40.2", codec: "aac", profile: "AAC-LC",
          bitrate: 256, bitrate_source: "measured", sample_rate: 48000, channels: 2 },
        { url: "https://example.com/low.m3u8" },
      ] }],
      radiobrowser: null,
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
  it.each([1, 2, 4])("rejects schema v%i instead of displaying stations", async (schema_version) => {
    vi.stubGlobal("fetch", vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ...catalog, schema_version })));
    await render("/radio");
    await waitForText("Unsupported radio catalog format");
    expect(stage().textContent).not.toContain("Jazz FM");
  });

  it("opens a direct link and filters schema v3 without fetching streams", async () => {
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
    expect(stage().innerHTML).not.toContain(variantUrl);
    expect(stage().textContent).toContain("Choose a playback device in the player bar");
    expect(stationButton("Play Jazz FM").disabled).toBe(true);
    await act(() => stationButton("Play Jazz FM").click());

    await act(() => setFilter("  JAZZ france  "));
    expect(stage().textContent).toContain("1 of 2 stations");
    expect(stage().textContent).not.toContain("Public FM");
    await act(() => setGenre("Public Radio"));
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
    await act(() => setGenre("Public Radio"));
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
