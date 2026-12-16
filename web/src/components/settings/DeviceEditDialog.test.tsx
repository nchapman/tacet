// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { audioQualityStop } from "@/api/format";
import { openSelect, selectOptionByText, stubPointerCapture } from "@/test/radixSelect";
import type { AudioQuality, ZoneSnapshot } from "@/api/types";

const { updateDevice } = vi.hoisted(() => ({ updateDevice: vi.fn() }));
vi.mock("@/api/client", () => ({ tacetClient: { updateDevice } }));

const { DeviceEditDialog } = await import("./DeviceEditDialog");

const flush = () => new Promise((r) => setTimeout(r, 0));

let root: Root;
let container: HTMLDivElement;

beforeAll(() => stubPointerCapture());

/** Open the audio-quality menu and return the rendered options. */
const openQualityMenu = () => openSelect('[aria-label="Audio quality"]');

/** The rendered text of a quality stop, matching the component's option label. */
const stopText = (value: string, codec: "opus" | "aac" = "opus") => {
  const s = audioQualityStop(value as AudioQuality, codec);
  return `${s.label} — ${s.detail}`;
};

/** Pick a quality stop through the Radix Select menu. */
async function selectQuality(value: string, codec: "opus" | "aac" = "opus") {
  await selectOptionByText(await openQualityMenu(), stopText(value, codec));
}

function qualityTrigger(): HTMLElement {
  return document.body.querySelector('[aria-label="Audio quality"]')!;
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  updateDevice.mockReset().mockResolvedValue({
    id: "DEV1",
    hidden: false,
    private: false,
    lastSeen: 0,
    updatedAt: 0,
  });
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const render = (node: ReactNode) => act(() => root.render(node));

function zone(over: Partial<ZoneSnapshot> = {}): ZoneSnapshot {
  return {
    zoneId: "uuid:DEV1",
    deviceIdentity: "DEV1",
    icon: "speaker",
    private: false,
    audioQuality: "original",
    revision: 1,
    renderer: {
      id: "uuid:DEV1",
      name: "Studio",
      kind: "upnp",
      model: "Z30 PRO",
      location: "http://192.168.1.10/d.xml",
      host: "192.168.1.10",
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
    },
    state: "idle",
    positionSec: 0,
    positionUpdatedAt: "2026-12-01T00:00:00Z",
    durationSec: 0,
    volume: 40,
    muted: false,
    shuffle: false,
    repeat: "off",
    queue: [],
    currentIndex: -1,
    gaplessArmed: false,
    eventsActive: false,
    ...over,
  } as ZoneSnapshot;
}

// Set an <input>/<select> value through the native setter so React's onChange fires.
function fire(el: HTMLInputElement | HTMLSelectElement, value: string) {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement : HTMLInputElement;
  const setter = Object.getOwnPropertyDescriptor(proto.prototype, "value")!.set!;
  setter.call(el, value);
  el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
}

describe("DeviceEditDialog", () => {
  it("seeds name/icon from the RAW overrides, not the effective values", async () => {
    // No overrides present: the name field is empty (placeholder shows derived name),
    // and the effective "speaker" icon is NOT treated as a user override.
    await render(
      <DeviceEditDialog zone={zone()} isLocal transcodeAvailable open onOpenChange={() => {}} />,
    );
    await act(flush);
    const nameInput = document.body.querySelector<HTMLInputElement>("input")!;
    expect(nameInput.value).toBe("");
    expect(nameInput.getAttribute("placeholder")).toBe("Studio");
    expect(
      document.body.querySelector<HTMLButtonElement>('[aria-label="Auto"]')?.getAttribute("aria-checked"),
    ).toBe("true");
  });

  it("leaves hiding to the device list — no hide control in the panel", async () => {
    // Hide/unhide is a direct list action (row eye-off button + recovery-list
    // Unhide); the panel keeps only the host-only private boundary.
    await render(<DeviceEditDialog zone={zone()} transcodeAvailable open onOpenChange={() => {}} />);
    await act(flush);
    expect(document.body.textContent).not.toContain("Hide this device");
    expect(document.body.querySelector('[aria-label="Hide device"]')).toBeNull();
    expect(document.body.querySelector('[aria-label="Private device"]')).toBeTruthy();
  });

  it("sends ONLY the changed field: toggling private does not pin name or icon", async () => {
    let open = true;
    await render(
      <DeviceEditDialog
        zone={zone({ nameOverride: "Studio", iconOverride: "speaker" })}
        transcodeAvailable
        open={open}
        onOpenChange={(o) => (open = o)}
      />,
    );
    await act(flush);
    // Seed reflects the existing overrides.
    expect(document.body.querySelector<HTMLInputElement>("input")!.value).toBe("Studio");

    const privateSwitch = document.body.querySelector<HTMLButtonElement>(
      '[aria-label="Private device"]',
    )!;
    await act(async () => {
      privateSwitch.click();
      await flush();
    });
    const save = Array.from(document.body.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Save",
    )!;
    await act(async () => {
      save.click();
      await flush();
    });
    expect(updateDevice).toHaveBeenCalledTimes(1);
    // The whole point: an unrelated save must not rewrite name/icon/hidden.
    expect(updateDevice).toHaveBeenCalledWith("DEV1", { private: true });
    expect(open).toBe(false);
  });

  it("sends each edited field and drops untouched ones", async () => {
    await render(<DeviceEditDialog zone={zone()} transcodeAvailable open onOpenChange={() => {}} />);
    await act(flush);
    const nameInput = document.body.querySelector<HTMLInputElement>("input")!;
    const tvIcon = document.body.querySelector<HTMLButtonElement>('[aria-label="tv"]')!;
    await act(async () => {
      fire(nameInput, "Kitchen");
      tvIcon.click();
      await flush();
    });
    await selectQuality("wav");
    const save = Array.from(document.body.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Save",
    )!;
    await act(async () => {
      save.click();
      await flush();
    });
    expect(updateDevice).toHaveBeenCalledWith("DEV1", {
      name: "Kitchen",
      icon: "tv",
      audioQuality: "wav",
    });
  });

  it("sends a null name when an existing override is cleared (revert to derived)", async () => {
    await render(
      <DeviceEditDialog
        zone={zone({ nameOverride: "Studio" })}
        transcodeAvailable
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    const nameInput = document.body.querySelector<HTMLInputElement>("input")!;
    await act(async () => {
      fire(nameInput, "   ");
      await flush();
    });
    const save = Array.from(document.body.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Save",
    )!;
    await act(async () => {
      save.click();
      await flush();
    });
    expect(updateDevice.mock.calls[0][1].name).toBeNull();
  });

  it("sends nothing and just closes when no field changed", async () => {
    await render(<DeviceEditDialog zone={zone()} transcodeAvailable open onOpenChange={() => {}} />);
    await act(flush);
    const save = Array.from(document.body.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Save",
    )!;
    await act(async () => {
      save.click();
      await flush();
    });
    expect(updateDevice).not.toHaveBeenCalled();
  });
});

describe("DeviceEditDialog audio quality capabilities", () => {
  // Options only exist while the Radix Select menu is open; Radix exposes no
  // value attribute, so assertions work on the rendered option text.
  const optionTexts = async () => (await openQualityMenu()).map((o) => o.textContent ?? "");
  const triggerText = () => qualityTrigger().textContent ?? "";

  function lossyZone(over: Partial<ZoneSnapshot> = {}, sinkProtocols?: string[]): ZoneSnapshot {
    const base = zone(over);
    return {
      ...base,
      renderer: { ...base.renderer, sinkProtocols },
    };
  }

  it("offers all stops with codec-aware Opus labels when transcoding is available", async () => {
    await render(
      <DeviceEditDialog
        zone={lossyZone({}, ["HTTP/Getty/JPEG", "audio/opus"])}
        transcodeAvailable
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    expect(await optionTexts()).toEqual([
      stopText("opus_96"),
      stopText("opus_128"),
      stopText("opus_160"),
      stopText("opus_256"),
      stopText("original"),
      stopText("wav"),
    ]);
    expect(document.body.textContent).toContain("Applies on next track.");
    expect(document.body.textContent).toContain("For live radio, the lossy bitrate is a ceiling.");
    expect(document.body.textContent).toContain("WAV conversion is not supported for live radio.");
  });

  it("uses AAC labels for an AAC-only renderer", async () => {
    await render(
      <DeviceEditDialog
        zone={lossyZone({}, ["HTTP/Getty/JPEG", "audio/aac"])}
        transcodeAvailable
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    const texts = await optionTexts();
    expect(texts).toContain("Standard — AAC · 128 kbps");
    expect(texts.some((t) => t!.includes("Opus"))).toBe(false);
  });

  it("hides lossy stops and warns when the server cannot transcode", async () => {
    await render(
      <DeviceEditDialog
        zone={lossyZone({}, ["audio/opus"])}
        transcodeAvailable={false}
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    // WAV requires ffmpeg; without a transcoder it would 503, so only Original is offered.
    expect(await optionTexts()).toEqual([stopText("original")]);
    expect(document.body.textContent).toContain("Install ffmpeg");
    expect(document.body.textContent).not.toContain("Applies on next track.");
  });

  it("restricts a renderer without a lossy codec to Original while keeping WAV available with ffmpeg", async () => {
    // Non-empty sinkProtocols without opus/aac → rendererLossyCodec is null:
    // lossy transcoding is impossible, but WAV still streams when ffmpeg exists.
    await render(
      <DeviceEditDialog
        zone={lossyZone({}, ["HTTP/Getty/JPEG"])}
        transcodeAvailable
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    expect(await optionTexts()).toEqual([stopText("original"), stopText("wav")]);
    expect(document.body.textContent).toContain("Applies on next track.");
    expect(document.body.textContent).not.toContain("Install ffmpeg");
  });

  it("normalizes a stale WAV quality to Original when the server cannot transcode", async () => {
    // WAV needs a transcoder; a zone still stored at "wav" after ffmpeg went
    // away must not render a blank select, and must not claim "Applies on
    // next track" for a quality that cannot be served.
    await render(
      <DeviceEditDialog
        zone={lossyZone({ audioQuality: "wav" }, ["audio/opus"])}
        transcodeAvailable={false}
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    expect(await optionTexts()).toEqual([stopText("original")]);
    expect(triggerText()).toContain("Original");
    expect(document.body.textContent).toContain("Install ffmpeg");
    // Display-only normalization: an unrelated save must not patch the stale
    // override.
    const save = Array.from(document.body.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Save",
    )!;
    await act(async () => {
      save.click();
      await flush();
    });
    expect(updateDevice).not.toHaveBeenCalled();
  });

  it("does not claim ffmpeg when a lossless-only renderer has no transcoder", async () => {
    // The libopus hint is only relevant when the renderer negotiated a lossy
    // codec; a lossless-only renderer gains nothing from it, so the copy must
    // not mention ffmpeg and the (normalized) Original stop simply applies.
    await render(
      <DeviceEditDialog
        zone={lossyZone({}, ["HTTP/Getty/JPEG"])}
        transcodeAvailable={false}
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    expect(await optionTexts()).toEqual([stopText("original")]);
    expect(triggerText()).toContain("Original");
    expect(document.body.textContent).not.toContain("Install ffmpeg");
    expect(document.body.textContent).toContain("Applies on next track.");
  });

  it("shows a stale lossy quality as Original on a lossless renderer", async () => {
    await render(
      <DeviceEditDialog
        zone={lossyZone({ audioQuality: "opus_256" }, ["HTTP/Getty/JPEG"])}
        transcodeAvailable
        open
        onOpenChange={() => {}}
      />,
    );
    await act(flush);
    expect(triggerText()).toContain("Original");
    // Untouched stale setting must not be patched on an unrelated save.
    const save = Array.from(document.body.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Save",
    )!;
    await act(async () => {
      save.click();
      await flush();
    });
    expect(updateDevice).not.toHaveBeenCalled();
  });
});
