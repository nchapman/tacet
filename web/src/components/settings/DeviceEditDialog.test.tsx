// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ZoneSnapshot } from "@/api/types";

const { updateDevice } = vi.hoisted(() => ({ updateDevice: vi.fn() }));
vi.mock("@/api/client", () => ({ tacetClient: { updateDevice } }));

const { DeviceEditDialog } = await import("./DeviceEditDialog");

const flush = () => new Promise((r) => setTimeout(r, 0));

let root: Root;
let container: HTMLDivElement;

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
  it("writes the edited name, icon, private and quality through the PATCH API", async () => {
    let open = true;
    await render(
      <DeviceEditDialog zone={zone()} isLocal open={open} onOpenChange={(o) => (open = o)} />,
    );
    await act(flush);

    // Dialog content is portaled onto document.body.
    const nameInput = document.body.querySelector<HTMLInputElement>(
      'input[placeholder="Override the device name"]',
    )!;
    expect(nameInput).toBeTruthy();
    expect(nameInput.value).toBe("Studio");

    const privateSwitch = document.body.querySelector<HTMLButtonElement>('[aria-label="Private device"]')!;
    const tvIcon = document.body.querySelector<HTMLButtonElement>('[aria-label="tv"]')!;
    const quality = document.body.querySelector<HTMLSelectElement>("select")!;

    await act(async () => {
      fire(nameInput, "Kitchen");
      tvIcon.click();
      privateSwitch.click();
      fire(quality, "wav");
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
    expect(updateDevice).toHaveBeenCalledWith("DEV1", {
      name: "Kitchen",
      icon: "tv",
      hidden: false,
      private: true,
      audioQuality: "wav",
    });
  });

  it("sends a null name when the field is cleared (revert to server-derived name)", async () => {
    await render(<DeviceEditDialog zone={zone()} open onOpenChange={() => {}} />);
    await act(flush);
    const nameInput = document.body.querySelector<HTMLInputElement>(
      'input[placeholder="Override the device name"]',
    )!;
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
});
