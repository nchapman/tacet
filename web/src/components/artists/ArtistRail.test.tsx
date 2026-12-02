// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient } from "@/api/client";
import type { ArtistSummary, PagedResponse } from "@/api/types";
import { ARTIST_PAGE_SIZE, ArtistRail, findCachedArtistSummary } from "@/components/artists/ArtistRail";
import { queryKeys } from "@/lib/query";
import { scrollStore } from "@/lib/scroll";

describe("findCachedArtistSummary", () => {
  it("finds artists case-insensitively across any cached artist page", () => {
    const client = new QueryClient();
    const page0: PagedResponse<ArtistSummary> = {
      items: [{ name: "Bill Evans", albumCount: 3, trackCount: 20, providers: ["local"] }],
      total: 150,
      offset: 0,
      limit: ARTIST_PAGE_SIZE,
    };
    const page1: PagedResponse<ArtistSummary> = {
      items: [{ name: "Miles Davis", albumCount: 8, trackCount: 54, providers: ["local"] }],
      total: 150,
      offset: ARTIST_PAGE_SIZE,
      limit: ARTIST_PAGE_SIZE,
    };

    client.setQueryData(queryKeys.library.artists({ limit: ARTIST_PAGE_SIZE, offset: 0 }), page0);
    client.setQueryData(
      queryKeys.library.artists({ limit: ARTIST_PAGE_SIZE, offset: ARTIST_PAGE_SIZE }),
      page1,
    );

    expect(findCachedArtistSummary(client, "miles davis")).toEqual(page1.items[0]);
    expect(findCachedArtistSummary(client, "BILL EVANS")).toEqual(page0.items[0]);
    expect(findCachedArtistSummary(client, "Unknown Artist")).toBeUndefined();
    expect(findCachedArtistSummary(client, "")).toBeUndefined();
  });
});

describe("ArtistRail", () => {
  let root: Root;
  let container: HTMLDivElement;

  function mkArtist(name: string, overrides: Partial<ArtistSummary> = {}): ArtistSummary {
    return { name, albumCount: 3, trackCount: 20, providers: ["local"], ...overrides };
  }

  function mkPage(items: ArtistSummary[], total: number, offset: number): PagedResponse<ArtistSummary> {
    return { items, total, offset, limit: ARTIST_PAGE_SIZE };
  }

  function makeQueryClient(gcTime = 0) {
    return new QueryClient({ defaultOptions: { queries: { retry: false, gcTime } } });
  }

  function deferred<T>() {
    let resolve!: (value: T) => void;
    let reject!: (err: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  }

  async function flush() {
    // Two rounds: react-query's promise chain schedules its observer notification
    // (setTimeout 0) a few microtasks after the queryFn promise resolves.
    for (let i = 0; i < 2; i++) {
      await act(async () => {
        await Promise.resolve();
        vi.advanceTimersByTime(1);
      });
    }
  }

  async function renderRail(
    props: Partial<Parameters<typeof ArtistRail>[0]> = {},
    qc = makeQueryClient(),
  ) {
    const onSelectArtist = vi.fn();
    const onPageError = vi.fn();
    const element = (
      <MemoryRouter>
        <QueryClientProvider client={qc}>
          <ArtistRail
            effectiveArtist=""
            mobileDetailOpen={false}
            onSelectArtist={onSelectArtist}
            onPageError={onPageError}
            {...props}
          />
        </QueryClientProvider>
      </MemoryRouter>
    );
    await act(async () => root.render(element));
    await flush();
    return { onSelectArtist, onPageError, qc };
  }

  const railEl = () => container.querySelector<HTMLElement>("[data-scroll-stage]")!;

  /** Simulates a user scroll; large jumps also need the 80ms settle window to elapse. */
  async function scrollTo(top: number) {
    const el = railEl();
    await act(async () => {
      el.scrollTop = top;
      el.dispatchEvent(new Event("scroll"));
      vi.advanceTimersByTime(1); // rAF -> readMetrics
    });
    await act(async () => {
      vi.advanceTimersByTime(80); // settle debounce for big jumps
    });
    await flush();
  }

  const rowButton = (name: string) =>
    Array.from(container.querySelectorAll("button")).find((b) => b.textContent?.includes(name));

  const skeletons = () => container.querySelectorAll('div[aria-hidden="true"]');

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers();
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => window.setTimeout(() => cb(0), 0));
    vi.stubGlobal("cancelAnimationFrame", (id: number) => window.clearTimeout(id));
    // jsdom has no layout; give the virtualizer a real 560px (10-row) viewport.
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(560);
    scrollStore.clear();
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("shows skeletons while page 0 loads, then renders rows with album/track counts", async () => {
    const page = deferred<PagedResponse<ArtistSummary>>();
    vi.spyOn(tacetClient, "listLibraryArtists").mockReturnValue(page.promise);

    const { onPageError } = await renderRail();
    expect(skeletons().length).toBe(10);
    expect(container.textContent).not.toContain("No artists");

    page.resolve(
      mkPage(
        [mkArtist("Bill Evans"), mkArtist("Nala Sinephro", { albumCount: 1, trackCount: 1 })],
        2,
        0,
      ),
    );
    await flush();

    expect(skeletons().length).toBe(0);
    expect(container.textContent).toContain("Bill Evans");
    expect(container.textContent).toContain("3 albums · 20 tracks");
    expect(container.textContent).toContain("1 album · 1 track");
    expect(onPageError).toHaveBeenCalledWith(null);
  });

  it("shows the empty-library message when there are no artists", async () => {
    vi.spyOn(tacetClient, "listLibraryArtists").mockResolvedValue(mkPage([], 0, 0));

    await renderRail();

    expect(container.textContent).toContain("No artists in your library yet.");
    expect(skeletons().length).toBe(0);
  });

  it("selects an artist on click and highlights the active row case-insensitively", async () => {
    vi.spyOn(tacetClient, "listLibraryArtists").mockResolvedValue(
      mkPage([mkArtist("Bill Evans"), mkArtist("Miles Davis")], 2, 0),
    );

    const { onSelectArtist } = await renderRail({ effectiveArtist: "bill evans" });

    const active = rowButton("Bill Evans")!;
    expect(active.className).toContain("md:bg-white/[0.11]");
    expect(rowButton("Miles Davis")!.className).not.toContain("md:bg-white/[0.11]");

    await act(async () => rowButton("Miles Davis")!.click());
    expect(onSelectArtist).toHaveBeenCalledWith("Miles Davis");
  });

  it("prefers committed hero art, then cached Qobuz art, then the library summary art", async () => {
    vi.spyOn(tacetClient, "listLibraryArtists").mockResolvedValue(
      mkPage([mkArtist("Bill Evans", { artworkUrl: "/media/art/lib-bill" })], 1, 0),
    );
    // Keep observer-less seeded cache entries alive across fake-timer advances.
    const qc = makeQueryClient(Infinity);
    qc.setQueryData(queryKeys.qobuz.artist({ name: "Bill Evans" }), {
      artist: { id: 1, name: "Bill Evans", artworkUrl: "/media/art/qobuz-bill" },
      albums: [],
    });

    await renderRail(
      { committedArtist: "Bill Evans", committedHeroArt: "/media/art/hero-bill" },
      qc,
    );
    expect(container.querySelector("img")!.getAttribute("src")).toBe("/media/art/hero-bill?w=400");

    // Without a committed hero, the cached Qobuz portrait wins over the library art.
    await act(async () =>
      root.render(
        <MemoryRouter>
          <QueryClientProvider client={qc}>
            <ArtistRail effectiveArtist="" mobileDetailOpen={false} onSelectArtist={vi.fn()} />
          </QueryClientProvider>
        </MemoryRouter>,
      ),
    );
    expect(container.querySelector("img")!.getAttribute("src")).toBe("/media/art/qobuz-bill?w=400");

    // A cached 404 (null) falls through to the library summary artwork.
    qc.setQueryData(queryKeys.qobuz.artist({ name: "Bill Evans" }), null);
    await act(async () =>
      root.render(
        <MemoryRouter>
          <QueryClientProvider client={qc}>
            <ArtistRail effectiveArtist="x" mobileDetailOpen={false} onSelectArtist={vi.fn()} />
          </QueryClientProvider>
        </MemoryRouter>,
      ),
    );
    expect(container.querySelector("img")!.getAttribute("src")).toBe("/media/art/lib-bill?w=400");
  });

  it("prefetches page 1 near the boundary, then mounts its rows after scrolling (skeletons while pending)", async () => {
    const page0 = mkPage(
      Array.from({ length: 100 }, (_, i) => mkArtist(`Artist ${String(i).padStart(3, "0")}`)),
      250,
      0,
    );
    const page1 = deferred<PagedResponse<ArtistSummary>>();
    const artistsSpy = vi
      .spyOn(tacetClient, "listLibraryArtists")
      .mockImplementation((query = {}) =>
        query.offset === 100 ? page1.promise : Promise.resolve(page0),
      );

    const { onSelectArtist } = await renderRail();
    expect(artistsSpy).toHaveBeenCalledTimes(1);
    expect(artistsSpy).toHaveBeenCalledWith(
      { limit: 100, offset: 0 },
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    expect(container.textContent).toContain("Artist 000");

    // Scroll so the mounted window ends 8 rows before page 1 -> lookahead prefetch fires.
    await scrollTo(70 * 56);
    expect(artistsSpy).toHaveBeenCalledWith(
      { limit: 100, offset: 100 },
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    expect(container.textContent).toContain("Artist 057");
    expect(container.textContent).not.toContain("Artist 150");

    // Just past the page boundary the lookbehind targets page 0, which is already
    // mounted — it must be skipped rather than refetched.
    await scrollTo(112 * 56 + 8);
    expect(artistsSpy.mock.calls.filter(([q]) => (q?.offset ?? 0) === 0)).toHaveLength(1);
    expect(skeletons().length).toBeGreaterThan(0); // page 1 rows still pending

    // Jump into page 1: its rows mount as skeletons until the page resolves.
    await scrollTo(150 * 56);
    expect(container.textContent).not.toContain("Artist 000");
    expect(container.textContent).not.toContain("Artist 150");
    expect(skeletons().length).toBeGreaterThan(0);

    page1.resolve(
      mkPage(
        Array.from({ length: 100 }, (_, i) => mkArtist(`Artist ${String(i + 100).padStart(3, "0")}`)),
        250,
        100,
      ),
    );
    await flush();

    expect(skeletons().length).toBe(0);
    expect(container.textContent).toContain("Artist 150");
    await act(async () => rowButton("Artist 150")!.click());
    expect(onSelectArtist).toHaveBeenCalledWith("Artist 150");
  });

  it("reports extra-page failures through onPageError", async () => {
    const page0 = mkPage(
      Array.from({ length: 100 }, (_, i) => mkArtist(`Artist ${String(i).padStart(3, "0")}`)),
      150,
      0,
    );
    const failure = new Error("page 1 exploded");
    vi.spyOn(tacetClient, "listLibraryArtists").mockImplementation((query = {}) =>
      query.offset === 100 ? Promise.reject(failure) : Promise.resolve(page0),
    );

    const { onPageError } = await renderRail();
    expect(onPageError).toHaveBeenCalledWith(null);

    await scrollTo(150 * 56);
    await flush();

    expect(onPageError).toHaveBeenCalledWith(failure);
  });

  it("hides the rail on mobile while the detail pane is open", async () => {
    vi.spyOn(tacetClient, "listLibraryArtists").mockResolvedValue(mkPage([], 0, 0));

    await renderRail({ mobileDetailOpen: true });
    expect(container.firstElementChild!.className).toContain("hidden md:flex");

    await renderRail({ mobileDetailOpen: false });
    expect(container.firstElementChild!.className).toContain("flex w-full");
  });
});