// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { extractPaletteFromPixels, extractUltraBlurPalette, getCachedUltraBlurPalette } from "@/lib/ultrablur";
import { AlbumArt, AmbientBackdrop, isArtworkLoaded, markArtworkLoaded, resolveArtworkSrc } from "./artwork";

describe("resolveArtworkSrc", () => {
  it("returns an empty string when there is no artwork", () => {
    expect(resolveArtworkSrc(undefined)).toBe("");
    expect(resolveArtworkSrc("")).toBe("");
  });

  it("leaves external CDN URLs untouched", () => {
    const cdn = "https://cdn.example.com/covers/abc.jpg";
    expect(resolveArtworkSrc(cdn, "lg")).toBe(cdn);
  });

  it("appends the small width bucket to server-hosted art by default", () => {
    expect(resolveArtworkSrc("/media/art/local:1")).toBe("/media/art/local:1?w=400");
  });

  it("appends the large width bucket for hero artwork", () => {
    expect(resolveArtworkSrc("/media/art/local:1", "lg")).toBe("/media/art/local:1?w=1000");
  });

  it("uses & when the URL already has a query string", () => {
    expect(resolveArtworkSrc("/media/art/local:1?v=2")).toBe("/media/art/local:1?v=2&w=400");
  });

  it("never overrides an explicit width bucket", () => {
    expect(resolveArtworkSrc("/media/art/local:1?w=64", "lg")).toBe("/media/art/local:1?w=64");
    expect(resolveArtworkSrc("/media/art/local:1?v=2&w=64")).toBe("/media/art/local:1?v=2&w=64");
  });
});

describe("loaded-artwork cache", () => {
  it("tracks loaded urls and ignores empty strings", () => {
    expect(isArtworkLoaded("cache-test:a")).toBe(false);
    markArtworkLoaded("cache-test:a");
    expect(isArtworkLoaded("cache-test:a")).toBe(true);
    markArtworkLoaded("");
    expect(isArtworkLoaded("")).toBe(false);
  });

  it("evicts the oldest entry once the cache is full", () => {
    for (let i = 0; i <= 2000; i++) markArtworkLoaded(`cache-test:evict-${i}`);
    expect(isArtworkLoaded("cache-test:evict-0")).toBe(false);
    expect(isArtworkLoaded("cache-test:evict-2000")).toBe(true);

    // Re-marking an already-cached url at capacity must not evict anything.
    markArtworkLoaded("cache-test:evict-2000");
    markArtworkLoaded("cache-test:evict-2001");
    expect(isArtworkLoaded("cache-test:evict-1")).toBe(false);
    expect(isArtworkLoaded("cache-test:evict-2000")).toBe(true);
  });
});

describe("AlbumArt", () => {
  let root: Root;
  let container: HTMLDivElement;

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  const render = (node: React.ReactElement) => act(() => root.render(node));
  const mainImg = () => container.querySelector<HTMLImageElement>("img:not([aria-hidden])");

  it("renders the disc placeholder when there is no artwork", async () => {
    await render(<AlbumArt alt="cover" />);
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("svg")).not.toBeNull();
  });

  it("keeps a cold image lazy and hidden until it decodes, then fades it in", async () => {
    await render(<AlbumArt artworkUrl="/media/art/cold:1" alt="cover" />);
    const img = mainImg()!;
    expect(img.getAttribute("src")).toBe("/media/art/cold:1?w=400");
    expect(img.getAttribute("loading")).toBe("lazy");
    expect(img.getAttribute("decoding")).toBe("async");
    expect(img.className).toContain("opacity-0");

    await act(() => img.dispatchEvent(new Event("load")));
    expect(img.className).toContain("opacity-100");
    expect(img.getAttribute("loading")).toBe("eager");
    expect(isArtworkLoaded("/media/art/cold:1?w=400")).toBe(true);
  });

  it("paints an already-loaded image eagerly on the first frame", async () => {
    markArtworkLoaded("/media/art/warm:1?w=400");
    await render(<AlbumArt artworkUrl="/media/art/warm:1" alt="cover" />);
    const img = mainImg()!;
    expect(img.getAttribute("loading")).toBe("eager");
    expect(img.getAttribute("decoding")).toBe("sync");
    expect(img.className).toContain("opacity-100");
  });

  it("treats priority images as eager even when cold", async () => {
    await render(<AlbumArt artworkUrl="/media/art/priority:1" alt="cover" priority />);
    expect(mainImg()!.getAttribute("loading")).toBe("eager");
  });

  it("paints synchronously when the browser already has the image decoded in memory", async () => {
    // jsdom never decodes images; simulate a browser memory-cache hit.
    vi.spyOn(HTMLImageElement.prototype, "complete", "get").mockReturnValue(true);
    vi.spyOn(HTMLImageElement.prototype, "naturalWidth", "get").mockReturnValue(400);
    await render(<AlbumArt artworkUrl="/media/art/memcache:1" alt="cover" />);
    const img = mainImg()!;
    expect(img.className).toContain("opacity-100");
    expect(img.getAttribute("loading")).toBe("eager");
    expect(isArtworkLoaded("/media/art/memcache:1?w=400")).toBe(true);
  });

  it("falls back to the disc placeholder when the image fails to load", async () => {
    await render(<AlbumArt artworkUrl="/media/art/broken:1" alt="cover" />);
    await act(() => mainImg()!.dispatchEvent(new Event("error")));
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("svg")).not.toBeNull();
  });

  it("recovers when the artwork url changes after a failure", async () => {
    await render(<AlbumArt artworkUrl="/media/art/broken:2" alt="cover" />);
    await act(() => mainImg()!.dispatchEvent(new Event("error")));
    expect(container.querySelector("img")).toBeNull();

    await render(<AlbumArt artworkUrl="/media/art/fixed:2" alt="cover" />);
    expect(mainImg()!.getAttribute("src")).toBe("/media/art/fixed:2?w=400");
  });

  it("shows a cached small thumbnail instantly under a large hero while the hero loads", async () => {
    markArtworkLoaded("/media/art/hero:1?w=400");
    await render(<AlbumArt artworkUrl="/media/art/hero:1" alt="cover" size="lg" />);
    const imgs = Array.from(container.querySelectorAll("img"));
    expect(imgs).toHaveLength(2);

    const base = imgs.find((i) => i.getAttribute("aria-hidden") === "true")!;
    expect(base.getAttribute("src")).toBe("/media/art/hero:1?w=400");
    expect(base.getAttribute("loading")).toBe("eager");

    const hero = mainImg()!;
    expect(hero.getAttribute("src")).toBe("/media/art/hero:1?w=1000");
    expect(hero.className).toContain("opacity-0");

    await act(() => hero.dispatchEvent(new Event("load")));
    expect(hero.className).toContain("opacity-100");
  });
});

describe("AmbientBackdrop", () => {
  let root: Root;
  let container: HTMLDivElement;

  // 48x48 solid teal cover pixels for the (real) palette extractor.
  const pixels = new Uint8ClampedArray(48 * 48 * 4);
  for (let i = 0; i < 48 * 48; i++) {
    pixels.set([20, 120, 140, 255], i * 4);
  }

  /** Browser-boundary stub: an Image that "loads" or "fails" on the microtask queue. */
  function stubImage(outcome: "load" | "error") {
    class FakeImage {
      crossOrigin = "";
      decoding = "";
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      private value = "";
      get src() {
        return this.value;
      }
      set src(v: string) {
        this.value = v;
        if (v) void Promise.resolve().then(() => (outcome === "load" ? this.onload?.() : this.onerror?.()));
      }
    }
    vi.stubGlobal("Image", FakeImage);
  }

  function stubCanvas() {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
      drawImage: () => {},
      getImageData: () => ({ data: pixels }),
    } as unknown as CanvasRenderingContext2D);
  }

  const meshLayers = () =>
    Array.from(container.querySelectorAll<HTMLDivElement>("div[style]")).filter((d) =>
      d.style.backgroundImage.startsWith("radial-gradient(64%"),
    );

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.useFakeTimers();
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => window.setTimeout(() => cb(0), 0));
    vi.stubGlobal("cancelAnimationFrame", (id: number) => window.clearTimeout(id));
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

  const render = (node: React.ReactElement) => act(() => root.render(node));
  const flush = () => act(async () => {});
  /** Let the 700ms crossfade + 900ms outgoing-layer cleanup finish. */
  const settleCrossfade = () =>
    act(async () => {
      vi.advanceTimersByTime(901);
    });

  it("renders the default palette mesh when there is no artwork", async () => {
    await render(<AmbientBackdrop />);
    const layers = meshLayers();
    expect(layers).toHaveLength(1);
    expect(layers[0].style.backgroundImage).toContain("rgb(42, 98, 128)");
  });

  it("uses supplied swatches without sampling the logo and restores the normal backdrop on track change", async () => {
    const image = vi.fn();
    vi.stubGlobal("Image", image);
    await render(<AmbientBackdrop artworkColors={["#FFFFFF", "#FF0000"]} artworkUrl="/radio.png" />);
    expect(image).not.toHaveBeenCalled();
    expect(meshLayers()[0].style.backgroundImage).toContain("rgb(237, 18, 18)");
    await render(<AmbientBackdrop artworkColors={["#FFFFFF", "#FF0000"]} />);
    expect(meshLayers()).toHaveLength(1);
    await render(<AmbientBackdrop />);
    await settleCrossfade();
    expect(meshLayers()).toHaveLength(1);
    expect(meshLayers()[0].style.backgroundImage).toContain("rgb(42, 98, 128)");
  });

  it("finishes the current color transition when the logo URL changes mid-fade", async () => {
    await render(<AmbientBackdrop />);
    await render(<AmbientBackdrop artworkColors={["#FF0000"]} />);
    await render(<AmbientBackdrop artworkColors={["#FF0000"]} artworkUrl="/radio.png" />);
    await settleCrossfade();
    expect(meshLayers()).toHaveLength(1);
    expect(meshLayers()[0].style.backgroundImage).toContain("rgb(237, 18, 18)");
  });

  it("scales mesh opacity with the requested intensity", async () => {
    await render(<AmbientBackdrop intensity="full" />);
    expect(meshLayers()[0].className).toContain("opacity-95");
    await render(<AmbientBackdrop intensity="hero" />);
    expect(meshLayers()[0].className).toContain("opacity-80");
    await render(<AmbientBackdrop intensity="subtle" />);
    expect(meshLayers()[0].className).toContain("opacity-55");
  });

  it("extracts a palette from readable artwork and renders it as a mesh gradient", async () => {
    stubImage("load");
    stubCanvas();
    const expected = extractPaletteFromPixels(pixels, 48, 48);

    await render(<AmbientBackdrop artworkUrl="/media/art/backdrop:ok" />);
    await flush();
    await settleCrossfade();

    const layers = meshLayers();
    expect(layers).toHaveLength(1);
    expect(layers[0].style.backgroundImage).toContain(expected.primary);
    expect(layers[0].style.backgroundImage).toContain(expected.deep);
    expect(container.querySelector("img")).toBeNull();
  });

  it("falls back to a blurred image when the CDN blocks canvas reads, and caches that failure", async () => {
    stubImage("error");
    await render(<AmbientBackdrop artworkUrl="/media/art/backdrop:cors" />);
    await flush();
    await settleCrossfade();

    const img = container.querySelector("img")!;
    expect(img.getAttribute("src")).toBe("/media/art/backdrop:cors?w=400");
    expect(img.className).toContain("blur-[100px]");
    expect(meshLayers()).toHaveLength(0);
    expect(getCachedUltraBlurPalette("/media/art/backdrop:cors?w=400")).toBeNull();

    // A fresh mount of the same artwork skips extraction and paints the fallback immediately.
    await act(async () => root.unmount());
    root = createRoot(container);
    await render(<AmbientBackdrop artworkUrl="/media/art/backdrop:cors" />);
    expect(container.querySelector("img")).not.toBeNull();
    expect(meshLayers()).toHaveLength(0);
  });

  it("drops to the default palette when even the blurred fallback image fails", async () => {
    stubImage("error");
    await render(<AmbientBackdrop artworkUrl="/media/art/backdrop:dead" />);
    await flush();
    await settleCrossfade();

    await act(() => container.querySelector("img")!.dispatchEvent(new Event("error")));
    expect(container.querySelector("img")).toBeNull();
    expect(meshLayers()[0].style.backgroundImage).toContain("rgb(42, 98, 128)");
  });

  it("keys the ambient palette by revision and ignores late extraction of the old portrait", async () => {
    const images: HTMLImageElement[] = [];
    vi.stubGlobal("Image", class {
      constructor() {
        const image = document.createElement("img");
        images.push(image);
        return image;
      }
    });
    stubCanvas();
    await render(<AmbientBackdrop artworkUrl="/media/art/qobuz/portrait?v=1" />);
    await render(<AmbientBackdrop artworkUrl="/media/art/qobuz/portrait?v=2" />);
    expect(images.map(img => img.getAttribute("src"))).toEqual([
      "/media/art/qobuz/portrait?v=1&w=400", "/media/art/qobuz/portrait?v=2&w=400",
    ]);
    await act(() => images[1].dispatchEvent(new Event("load")));
    await act(() => images[0].dispatchEvent(new Event("error")));
    await settleCrossfade();
    expect(getCachedUltraBlurPalette("/media/art/qobuz/portrait?v=2&w=400")).toBeTruthy();
    expect(container.querySelector("img")).toBeNull();
  });

  it("crossfades between cached palettes when the artwork changes", async () => {
    stubImage("load");
    stubCanvas();
    // Warm both palettes through the real extractor so both mounts are cache hits.
    await extractUltraBlurPalette("/media/art/backdrop:a?w=400");
    await extractUltraBlurPalette("/media/art/backdrop:b?w=400");

    await render(<AmbientBackdrop artworkUrl="/media/art/backdrop:a" />);
    expect(meshLayers()).toHaveLength(1);

    await render(<AmbientBackdrop artworkUrl="/media/art/backdrop:b" />);
    // Mid-crossfade: outgoing + incoming layers are both mounted.
    expect(meshLayers()).toHaveLength(2);

    await act(async () => {
      vi.advanceTimersByTime(1); // rAF flips visibility to the incoming layer
    });
    await act(async () => {
      vi.advanceTimersByTime(900); // crossfade completes; outgoing layer unmounts
    });
    expect(meshLayers()).toHaveLength(1);
  });
});
