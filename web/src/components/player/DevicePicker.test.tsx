// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ZoneSnapshot } from "@/api/types";
import type { BrowserPlayerController } from "@/hooks/useBrowserPlayer";

const { DeviceList } = await import("./DevicePicker");

const flush = () => new Promise((r) => setTimeout(r, 0));
let root: Root;
let container: HTMLDivElement;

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
    audioQuality: "original",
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

function browserPlayer(over: Partial<BrowserPlayerController> = {}): BrowserPlayerController {
  return {
    enabled: false,
    status: "off",
    zoneId: null,
    expectedZoneId: "",
    name: "This Browser",
    needsUnlock: false,
    error: null,
    enable: async () => null,
    disable: async () => {},
    rename: async () => {},
    unlockAudio: async () => {},
    reconnectNow: () => {},
    ...over,
  };
}

interface HarnessProps {
  zones: ZoneSnapshot[];
  browserPlayer?: BrowserPlayerController;
  onDone?: () => void;
  onEditZone?: (zone: ZoneSnapshot, isLocal: boolean) => void;
  onTransferZone?: (toZoneId: string) => Promise<boolean>;
  canTransfer?: boolean;
}

function harness({
  zones,
  browserPlayer: bp,
  onDone,
  onEditZone,
  onTransferZone,
  canTransfer,
}: HarnessProps) {
  return (
    <DeviceList
      zones={zones}
      activeZoneId=""
      discovering={false}
      browserPlayer={bp ?? browserPlayer()}
      onSelectZone={() => {}}
      onDiscover={() => {}}
      onOpenConnect={() => {}}
      onTransferZone={onTransferZone}
      canTransfer={canTransfer}
      onDone={onDone}
      onEditZone={onEditZone ?? (() => {})}
    />
  );
}

describe("DeviceList output selector", () => {
  it("has no inline quality slider button — quality lives in the edit dialog", async () => {
    await render(
      harness({ zones: [zone("uuid:spk", "Living Room", { audioQuality: "opus_128" })] }),
    );
    await act(flush);
    // The old SlidersHorizontal quality toggle and inline panel are gone.
    expect(container.querySelector('[title="Audio quality"]')).toBeNull();
    expect(container.querySelector('[aria-label^="Configure audio quality"]')).toBeNull();
    expect(container.textContent).not.toContain("Audio Quality");
    expect(container.querySelector('[role="slider"]')).toBeNull();
  });

  it("shows a pencil edit control per row that closes the host then opens the dialog", async () => {
    const calls: string[] = [];
    await render(
      harness({
        zones: [zone("uuid:spk", "Living Room")],
        onDone: () => calls.push("host-done"),
        onEditZone: (z, isLocal) => calls.push(`host-edit:${z.zoneId}:${isLocal}`),
      }),
    );
    await act(flush);
    const edit = container.querySelector<HTMLButtonElement>('[aria-label="Edit Living Room"]');
    expect(edit).toBeTruthy();
    await act(async () => {
      edit!.click();
      await flush();
    });
    // Host surface closes BEFORE the dialog opens (Radix modal-in-popover safety).
    expect(calls).toEqual(["host-done", "host-edit:uuid:spk:false"]);
  });

  it("marks the local browser endpoint row as local when opening the editor", async () => {
    const edited: Array<[string, boolean]> = [];
    await render(
      harness({
        zones: [zone("player:me", "My Computer")],
        browserPlayer: browserPlayer({ enabled: true, status: "connected", zoneId: "player:me" }),
        onEditZone: (z, isLocal) => edited.push([z.zoneId, isLocal]),
      }),
    );
    await act(flush);
    // The local endpoint is excluded from the remote list and gets its own row.
    expect(container.textContent).toContain("This device");
    const edit = container.querySelector<HTMLButtonElement>('[aria-label^="Edit "]');
    expect(edit).toBeTruthy();
    await act(async () => {
      edit!.click();
      await flush();
    });
    // isLocal=true for the browser endpoint row.
    expect(edited).toEqual([["player:me", true]]);
  });

  it("keeps the transfer action and quality badges on remote rows", async () => {
    const transferred: string[] = [];
    await render(
      harness({
        zones: [zone("uuid:spk", "Living Room", { audioQuality: "opus_256" })],
        canTransfer: true,
        onTransferZone: async (id) => {
          transferred.push(id);
          return true;
        },
      }),
    );
    await act(flush);
    // Quality badge preserved.
    expect(container.textContent).toContain("256k");
    const transfer = container.querySelector<HTMLButtonElement>(
      '[aria-label="Move playback to Living Room"]',
    );
    expect(transfer).toBeTruthy();
    await act(async () => {
      transfer!.click();
      await flush();
    });
    expect(transferred).toEqual(["uuid:spk"]);
  });

  it("renders the server icon glyph, giving cast groups their own icon", async () => {
    const castZone = (id: string, name: string, icon: string, model: string): ZoneSnapshot => {
      const base = zone(id, name);
      return { ...base, icon, renderer: { ...base.renderer, kind: "cast", model } };
    };
    await render(
      harness({
        zones: [
          castZone("cast:grp", "Tacet Test", "group", "Google Cast Group"),
          castZone("cast:spk", "Upstairs speaker", "cast", "Nest Audio"),
        ],
      }),
    );
    await act(flush);
    // The icon field is server-owned: a cast group row shows the group glyph
    // while a single Cast device keeps the cast glyph.
    expect(container.querySelector(".lucide-users")).toBeTruthy();
    expect(container.querySelector(".lucide-cast")).toBeTruthy();
  });
});