// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  extractPaletteFromPixels,
  extractUltraBlurPalette,
  getCachedUltraBlurPalette,
  hslToRgb,
  rgbToHsl,
} from "./ultrablur";

function parseRgb(str: string): [number, number, number] {
  const m = /^rgb\((\d+),\s*(\d+),\s*(\d+)\)$/.exec(str);
  if (!m) throw new Error(`unexpected rgb string: ${str}`);
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function makeCanvas(width: number, height: number, paint: (x: number, y: number) => [number, number, number]): Uint8ClampedArray {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const [r, g, b] = paint(x, y);
      const off = (y * width + x) * 4;
      data[off] = r;
      data[off + 1] = g;
      data[off + 2] = b;
      data[off + 3] = 255;
    }
  }
  return data;
}

describe("extractPaletteFromPixels (UltraBlur)", () => {
  it("extracts distinct colors from a two-tone red + blue album cover", () => {
    const pixels = makeCanvas(16, 16, (x) => (x < 8 ? [210, 45, 35] : [30, 95, 220]));
    const pal = extractPaletteFromPixels(pixels, 16, 16);

    const p1 = rgbToHsl(...parseRgb(pal.primary));
    const p2 = rgbToHsl(...parseRgb(pal.secondary));

    // One should be red-ish (< 30 or > 330) and the other blue-ish (190..260).
    const hues = [p1.h, p2.h];
    expect(hues.some((h) => h < 30 || h > 330)).toBe(true);
    expect(hues.some((h) => h > 190 && h < 260)).toBe(true);
  });

  it("extracts the vibrant accent from a mostly-white cover and clamps dark-mode lightness", () => {
    // 85% pure white background, 15% rich emerald stripe
    const pixels = makeCanvas(20, 20, (_x, y) => (y >= 17 ? [16, 185, 110] : [250, 250, 250]));
    const pal = extractPaletteFromPixels(pixels, 20, 20);
    const [r, g, b] = parseRgb(pal.primary);
    const hsl = rgbToHsl(r, g, b);

    expect(g).toBeGreaterThan(r);
    expect(hsl.l).toBeGreaterThanOrEqual(0.32);
    expect(hsl.l).toBeLessThanOrEqual(0.52);
  });

  it("keeps monochrome B&W covers classy low-saturation slate instead of inventing neon", () => {
    const pixels = makeCanvas(16, 16, (x, y) => ((x + y) % 2 === 0 ? [35, 35, 35] : [215, 215, 215]));
    const pal = extractPaletteFromPixels(pixels, 16, 16);
    const hsl = rgbToHsl(...parseRgb(pal.primary));

    expect(hsl.s).toBeLessThan(0.15);
    expect(hsl.l).toBeGreaterThanOrEqual(0.30);
    expect(hsl.l).toBeLessThanOrEqual(0.52);
  });

  it("falls back to the default palette when every pixel is transparent", () => {
    const pixels = new Uint8ClampedArray(8 * 8 * 4); // alpha stays 0
    expect(extractPaletteFromPixels(pixels, 8, 8)).toEqual({
      primary: "rgb(45, 96, 128)",
      secondary: "rgb(36, 112, 92)",
      accent: "rgb(54, 72, 118)",
      deep: "rgb(24, 34, 52)",
    });
  });

  it("ignores semi-transparent pixels below the alpha cutoff", () => {
    const solid = makeCanvas(8, 8, () => [200, 60, 40]);
    const faded = new Uint8ClampedArray(solid);
    for (let i = 0; i < 8 * 8; i++) faded[i * 4 + 3] = 127;
    // Same pigment, but nothing passes the alpha filter -> default fallback.
    expect(extractPaletteFromPixels(faded, 8, 8).primary).toBe("rgb(45, 96, 128)");
    expect(extractPaletteFromPixels(solid, 8, 8).primary).not.toBe("rgb(45, 96, 128)");
  });

  it("picks four well-separated stops from a four-color cover", () => {
    const pixels = makeCanvas(16, 16, (x, y) => {
      const quad = (y < 8 ? 0 : 2) + (x < 8 ? 0 : 1);
      return [
        [210, 45, 35],
        [30, 95, 220],
        [25, 170, 90],
        [225, 180, 40],
      ][quad] as [number, number, number];
    });
    const pal = extractPaletteFromPixels(pixels, 16, 16);
    const stops = [pal.primary, pal.secondary, pal.accent, pal.deep];
    expect(new Set(stops).size).toBe(4);
    // Deep anchor stays darker than the primary hero color.
    expect(rgbToHsl(...parseRgb(pal.deep)).l).toBeLessThan(rgbToHsl(...parseRgb(pal.primary)).l);
  });
});

describe("hslToRgb", () => {
  it("wraps out-of-range hues and handles the achromatic gray path", () => {
    expect(hslToRgb(390, 0.8, 0.4)).toEqual(hslToRgb(30, 0.8, 0.4));
    expect(hslToRgb(-30, 0.8, 0.4)).toEqual(hslToRgb(330, 0.8, 0.4));
    expect(hslToRgb(123, 0, 0.5)).toEqual({ r: 128, g: 128, b: 128 });
    // Lightness >= 0.5 uses the alternate chroma formula.
    const light = hslToRgb(300, 0.8, 0.7);
    const lightHsl = rgbToHsl(light.r, light.g, light.b);
    expect(lightHsl.l).toBeGreaterThan(0.65);
    expect(lightHsl.h).toBeGreaterThan(295);
    expect(lightHsl.h).toBeLessThan(305);
  });

  it("wraps hue-sector offsets on both sides of the color wheel", () => {
    // Magenta: red-dominant with green < blue exercises the +6 hue wrap in rgbToHsl.
    const magenta = rgbToHsl(200, 50, 150);
    expect(magenta.h).toBeGreaterThan(300);
    expect(magenta.h).toBeLessThan(360);
    // Hue 300 pushes the red channel's sector offset past 1 (tn > 1 wrap).
    const back = hslToRgb(magenta.h, magenta.s, magenta.l);
    expect(Math.abs(back.r - 200)).toBeLessThanOrEqual(1);
    expect(Math.abs(back.g - 50)).toBeLessThanOrEqual(1);
    expect(Math.abs(back.b - 150)).toBeLessThanOrEqual(1);
  });

  it("round-trips saturated colors through rgbToHsl within rounding error", () => {
    for (const [r, g, b] of [
      [210, 45, 35],
      [30, 95, 220],
      [25, 170, 90],
    ] as const) {
      const hsl = rgbToHsl(r, g, b);
      const back = hslToRgb(hsl.h, hsl.s, hsl.l);
      expect(Math.abs(back.r - r)).toBeLessThanOrEqual(1);
      expect(Math.abs(back.g - g)).toBeLessThanOrEqual(1);
      expect(Math.abs(back.b - b)).toBeLessThanOrEqual(1);
    }
  });
});

describe("extractUltraBlurPalette", () => {
  // 48x48 solid teal cover pixels for the (real) palette extractor.
  const pixels = new Uint8ClampedArray(48 * 48 * 4);
  for (let i = 0; i < 48 * 48; i++) pixels.set([20, 120, 140, 255], i * 4);

  let imageConstructions = 0;

  /** Browser-boundary stub: an Image that loads, fails, or hangs on the microtask queue. */
  function stubImage(outcome: "load" | "error" | "hang") {
    class FakeImage {
      crossOrigin = "";
      decoding = "";
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      private value = "";
      constructor() {
        imageConstructions += 1;
      }
      get src() {
        return this.value;
      }
      set src(v: string) {
        this.value = v;
        if (v && outcome !== "hang") {
          void Promise.resolve().then(() => (outcome === "load" ? this.onload?.() : this.onerror?.()));
        }
      }
    }
    vi.stubGlobal("Image", FakeImage);
  }

  function stubCanvas(ctx: Partial<CanvasRenderingContext2D> | null) {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(
      ctx as CanvasRenderingContext2D | null,
    );
  }

  const readableCanvas = () =>
    stubCanvas({ drawImage: () => {}, getImageData: () => ({ data: pixels }) as ImageData });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    imageConstructions = 0;
  });

  it("resolves null without caching when the runtime has no Image constructor", async () => {
    vi.stubGlobal("Image", undefined);
    const src = "/media/art/ub:noimage";

    await expect(extractUltraBlurPalette(src)).resolves.toBeNull();
    expect(getCachedUltraBlurPalette(src)).toBeUndefined();
  });

  it("resolves null for an empty src without creating an image", async () => {
    stubImage("load");
    await expect(extractUltraBlurPalette("")).resolves.toBeNull();
    expect(imageConstructions).toBe(0);
  });

  it("extracts and caches a palette, then serves repeat calls from cache", async () => {
    stubImage("load");
    readableCanvas();
    const src = "/media/art/ub:ok";

    const palette = await extractUltraBlurPalette(src);

    expect(palette).toEqual(extractPaletteFromPixels(pixels, 48, 48));
    expect(getCachedUltraBlurPalette(src)).toEqual(palette);

    await expect(extractUltraBlurPalette(src)).resolves.toEqual(palette);
    expect(imageConstructions).toBe(1);
  });

  it("deduplicates concurrent extractions of the same src into one image load", async () => {
    stubImage("load");
    readableCanvas();
    const src = "/media/art/ub:inflight";

    const first = extractUltraBlurPalette(src);
    const second = extractUltraBlurPalette(src);

    expect(second).toBe(first);
    expect(await first).toEqual(await second);
    expect(imageConstructions).toBe(1);
  });

  it("caches a null failure when the canvas has no 2d context", async () => {
    stubImage("load");
    stubCanvas(null);
    const src = "/media/art/ub:noctx";

    await expect(extractUltraBlurPalette(src)).resolves.toBeNull();
    expect(getCachedUltraBlurPalette(src)).toBeNull();
  });

  it("caches a null failure when cross-origin taint blocks pixel reads", async () => {
    stubImage("load");
    stubCanvas({
      drawImage: () => {},
      getImageData: () => {
        throw new DOMException("The canvas has been tainted", "SecurityError");
      },
    });
    const src = "/media/art/ub:tainted";

    await expect(extractUltraBlurPalette(src)).resolves.toBeNull();
    expect(getCachedUltraBlurPalette(src)).toBeNull();
    // Failure is cached: a retry must not construct another image.
    await expect(extractUltraBlurPalette(src)).resolves.toBeNull();
    expect(imageConstructions).toBe(1);
  });

  it("caches a null failure when the image itself errors", async () => {
    stubImage("error");
    const src = "/media/art/ub:broken";

    await expect(extractUltraBlurPalette(src)).resolves.toBeNull();
    expect(getCachedUltraBlurPalette(src)).toBeNull();
  });

  it("times out hung images without caching the failure so a retry can succeed", async () => {
    vi.useFakeTimers();
    stubImage("hang");
    const src = "/media/art/ub:hung";

    const pending = extractUltraBlurPalette(src);
    vi.advanceTimersByTime(10_000);

    await expect(pending).resolves.toBeNull();
    expect(getCachedUltraBlurPalette(src)).toBeUndefined();

    // The source recovers; a fresh attempt extracts normally.
    vi.useRealTimers();
    stubImage("load");
    readableCanvas();
    await expect(extractUltraBlurPalette(src)).resolves.toEqual(extractPaletteFromPixels(pixels, 48, 48));
  });

  it("evicts the oldest cached palette once the cache exceeds 120 entries", async () => {
    stubImage("error"); // fast path that still populates the cache (with null)
    for (let i = 0; i < 120; i++) {
      await extractUltraBlurPalette(`/media/art/ub:evict-${i}`);
    }
    expect(getCachedUltraBlurPalette("/media/art/ub:evict-0")).toBeNull();

    await extractUltraBlurPalette("/media/art/ub:evict-120");

    expect(getCachedUltraBlurPalette("/media/art/ub:evict-0")).toBeUndefined();
    expect(getCachedUltraBlurPalette("/media/art/ub:evict-1")).toBeNull();
    expect(getCachedUltraBlurPalette("/media/art/ub:evict-120")).toBeNull();
  });
});
