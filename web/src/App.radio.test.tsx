// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "@/App";
import type { RadioCatalog } from "@/api/types";

// Keep the real router, view, query, and client; isolate playback and SSE.
vi.mock("@/hooks/useLocalPlayer", () => {
  const player = {
    browserPlayer: { enabled: false, needsUnlock: false },
    nativePlayer: {},
    tacet: { settings: {}, zones: [], groups: [], activeZone: null, libraryStatus: null, qobuzStatus: null },
  };
  return { useLocalPlayer: () => player };
});

const stream = "https://example.com/live.mp3";
const catalog: RadioCatalog = {
  schema_version: 1,
  generated_at: "2026-12-11T02:11:10+00:00",
  sources: [],
  station_count: 2,
  stations: [
    {
      id: "jazz-fm", name: "Jazz FM", genre: "Jazz", homepage: "https://example.com/jazz", artwork: null, urls: [stream],
      radiobrowser: {
        stationuuid: "jazz", codec: "MP3", bitrate: 128, country: "France", language: "french",
        lastcheckok: true, lastchecktime: "2026-12-11T00:00:00Z",
      },
    },
    { id: "public-fm", name: "Public FM", genre: "Public Radio", homepage: "javascript:alert(1)", artwork: null, urls: [], radiobrowser: null },
  ],
};

let root: Root;
let container: HTMLDivElement;
let client: QueryClient;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() })));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
  client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0, staleTime: Infinity } } });
});

afterEach(async () => {
  await act(() => root.unmount());
  client.clear();
  container.remove();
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

describe("Radio route", () => {
  it("opens a direct link, loads the raw catalog, and filters without fetching streams", async () => {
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
    expect(stage().textContent).toContain("2 stations");
    expect(stage().textContent).toContain("Jazz · France");
    const links = [...stage().querySelectorAll("a")];
    expect(links.map((link) => link.href)).toEqual(["https://github.com/nchapman/tacet-radio", "https://example.com/jazz"]);
    expect(links[1].rel).toBe("noopener noreferrer");
    expect(stage().innerHTML).not.toContain(stream);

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
