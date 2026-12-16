// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { openSelect, stubPointerCapture } from "@/test/radixSelect";
import type { ZoneSnapshot } from "@/api/types";

const { listHiddenDevices, updateDevice } = vi.hoisted(() => ({
  listHiddenDevices: vi.fn(async () => [] as unknown[]),
  updateDevice: vi.fn(async () => ({})),
}));
vi.mock("@/api/client", () => ({ tacetClient: { updateDevice, listHiddenDevices } }));

const { PlaybackDevicesSection } = await import("./PlaybackDevicesSection");

const flush = () => new Promise((r) => setTimeout(r, 0));
let root: Root;
let container: HTMLDivElement;

beforeAll(() => stubPointerCapture());

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});
const render = (node: ReactNode) => act(() => root.render(node));

function zone(zoneId: string, name: string, over: Partial<ZoneSnapshot> = {}): ZoneSnapshot {
  return {
    zoneId,
    deviceIdentity: zoneId,
    icon: "speaker",
    private: false,
    revision: 1,
    renderer: {
      id: zoneId,
      name,
      kind: "upnp",
      model: "Speaker",
      location: `http://192.168.1.10/${zoneId}.xml`,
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

describe("PlaybackDevicesSection", () => {
  it("shows the real device name with a 'This device' badge only on the local zone", async () => {
    await render(
      <PlaybackDevicesSection
        zones={[zone("player:me", "Mac Chrome"), zone("uuid:spk", "Living Room")]}
        localZoneIds={["player:me"]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);

    // Both real names render.
    expect(container.textContent).toContain("Mac Chrome");
    expect(container.textContent).toContain("Living Room");
    // Exactly one "This device" badge, tied to the local zone.
    const badges = Array.from(container.querySelectorAll("span")).filter(
      (s) => s.textContent?.trim() === "This device",
    );
    expect(badges).toHaveLength(1);
  });

  it("marks private devices with a Private badge and leaves open devices unmarked", async () => {
    await render(
      <PlaybackDevicesSection
        zones={[zone("player:priv", "Secret Room", { private: true }), zone("uuid:open", "Living Room")]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);

    const privateBadges = Array.from(container.querySelectorAll("span")).filter(
      (s) => s.textContent?.trim() === "Private",
    );
    // Exactly one Private badge, only on the private zone — the open device is unmarked.
    expect(privateBadges).toHaveLength(1);
    const badgeRow = privateBadges[0].closest("li");
    expect(badgeRow?.textContent).toContain("Secret Room");
    expect(badgeRow?.textContent).not.toContain("Living Room");
  });

  it("opens the edit dialog for a device from its row button", async () => {
    await render(
      <PlaybackDevicesSection
        zones={[zone("uuid:spk", "Living Room")]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    const edit = container.querySelector<HTMLButtonElement>('[aria-label="Edit Living Room"]')!;
    expect(edit).toBeTruthy();
    await act(async () => {
      edit.click();
      await flush();
    });
    // Dialog is portaled to body; its title should now be present.
    expect(document.body.textContent).toContain("Edit device");
  });

  it("threads the server transcode capability into the edit dialog (no silent default)", async () => {
    // With transcodeAvailable=false the dialog must gate quality exactly like
    // the player path: a lossy-capable renderer offers only Original and warns
    // about ffmpeg — the settings path must not bypass gating via a default.
    await render(
      <PlaybackDevicesSection
        zones={[zone("uuid:spk", "Living Room")]}
        discovering={false}
        transcodeAvailable={false}
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    const edit = container.querySelector<HTMLButtonElement>('[aria-label="Edit Living Room"]')!;
    await act(async () => {
      edit.click();
      await flush();
    });
    const options = await openSelect('[aria-label="Audio quality"]');
    // Radix exposes no value attribute; assert on the rendered option text.
    expect(options.map((o) => o.textContent)).toEqual(["Original — Bit-perfect source"]);
    expect(document.body.querySelector('[aria-label="Audio quality"]')!.textContent).toContain(
      "Original",
    );
    expect(document.body.textContent).toContain("Install ffmpeg");
  });

  it("offers the full quality range in the edit dialog when transcoding is available", async () => {
    await render(
      <PlaybackDevicesSection
        zones={[zone("uuid:spk", "Living Room")]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    const edit = container.querySelector<HTMLButtonElement>('[aria-label="Edit Living Room"]')!;
    await act(async () => {
      edit.click();
      await flush();
    });
    const options = await openSelect('[aria-label="Audio quality"]');
    expect(options.map((o) => o.textContent)).toEqual([
      "Efficient — Opus · 96 kbps",
      "Standard — Opus · 128 kbps",
      "High — Opus · 160 kbps",
      "Very High — Opus · 256 kbps",
      "Original — Bit-perfect source",
      "WAV — Uncompressed PCM",
    ]);
  });

  it.each([
    { name: "Old name", displayName: "Kitchen", expected: "Kitchen" },
    { name: null, displayName: "uuid:gone", expected: "uuid:gone" },
    { name: "Garage", displayName: undefined, expected: "Garage" },
    { name: null, displayName: undefined, expected: "uuid:gone" },
  ])("labels a hidden device with displayName=$displayName and name=$name", async ({ name, displayName, expected }) => {
    const id = "uuid:gone";
    listHiddenDevices.mockResolvedValueOnce([{ id, name, displayName, hidden: true }]);
    await render(
      <PlaybackDevicesSection
        zones={[]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    const row = container.querySelector("li");
    expect(row?.textContent).toContain(expected);
    expect(row?.textContent?.split(id)).toHaveLength(2); // ID appears once, as label or secondary text.
  });

  it("hides a device straight from its row without opening the edit dialog", async () => {
    await render(
      <PlaybackDevicesSection
        zones={[zone("uuid:spk", "Living Room")]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    const hide = container.querySelector<HTMLButtonElement>('[aria-label="Hide Living Room"]')!;
    expect(hide).toBeTruthy();
    await act(async () => {
      hide.click();
      await flush();
    });
    // Hiding is a direct list action — one PATCH, no dialog involved.
    expect(updateDevice).toHaveBeenCalledWith("uuid:spk", { hidden: true });
    expect(document.body.textContent).not.toContain("Edit device");
  });

  it("refetches the recovery list after a successful hide", async () => {
    await render(
      <PlaybackDevicesSection
        zones={[zone("uuid:spk", "Living Room")]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    // The recovery list normally refreshes when zones.updated changes the zone
    // count; if that SSE frame is missed or delayed, the just-hidden device
    // would be absent from both lists, so a successful hide refetches explicitly.
    const before = listHiddenDevices.mock.calls.length;
    const hide = container.querySelector<HTMLButtonElement>('[aria-label="Hide Living Room"]')!;
    await act(async () => {
      hide.click();
      await flush();
    });
    expect(updateDevice).toHaveBeenCalledWith("uuid:spk", { hidden: true });
    expect(listHiddenDevices.mock.calls.length).toBe(before + 1);
  });

  it("reports a failed hide instead of silently dropping the row", async () => {
    updateDevice.mockRejectedValueOnce(new Error("server unavailable"));
    await render(
      <PlaybackDevicesSection
        zones={[zone("uuid:spk", "Living Room")]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    const hide = container.querySelector<HTMLButtonElement>('[aria-label="Hide Living Room"]')!;
    await act(async () => {
      hide.click();
      await flush();
    });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("server unavailable");
  });

  it("lists hidden devices for recovery and unhides on demand", async () => {
    listHiddenDevices.mockResolvedValueOnce([{ id: "uuid:gone", name: "Garage", hidden: true }]);
    await render(
      <PlaybackDevicesSection
        zones={[]}
        discovering={false}
        transcodeAvailable
        onDiscover={() => {}}
        onOpenConnect={() => {}}
      />,
    );
    await act(flush);
    expect(container.textContent).toContain("Hidden devices (1)");
    expect(container.textContent).toContain("Garage");

    const unhide = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Unhide",
    )!;
    expect(unhide).toBeTruthy();
    await act(async () => {
      unhide.click();
      await flush();
    });
    expect(updateDevice).toHaveBeenCalledWith("uuid:gone", { hidden: false });
  });
});
