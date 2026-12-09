// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Group, SavedRenderer, ZoneSnapshot } from "@/api/types";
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
    promote: async () => null,
    ...over,
  };
}

function songcastZone(
  zoneId: string,
  name: string,
  caps: { sender?: boolean; receiver?: boolean },
): ZoneSnapshot {
  const base = zone(zoneId, name);
  return {
    ...base,
    renderer: {
      ...base.renderer,
      kind: "openhome",
      songcastSender: caps.sender ?? false,
      songcastReceiver: caps.receiver ?? false,
    },
  };
}

function makeGroup(
  id: string,
  name: string,
  leaderZoneId: string,
  members: Array<[string, string, boolean]>,
): Group {
  return {
    id,
    name,
    technology: "songcast",
    leaderZoneId,
    members: members.map(([zoneId, memberName, leader]) => ({
      zoneId,
      deviceIdentity: zoneId,
      name: memberName,
      leader,
    })),
  };
}

interface HarnessProps {
  zones: ZoneSnapshot[];
  activeZoneId?: string;
  browserPlayer?: BrowserPlayerController;
  onDone?: () => void;
  onEditZone?: (zone: ZoneSnapshot, isLocal: boolean) => void;
  onTransferZone?: (toZoneId: string) => Promise<boolean>;
  canTransfer?: boolean;
  groups?: Group[];
  onCreateGroup?: (memberZoneIds: string[], leaderZoneId?: string, name?: string) => Promise<Group | undefined>;
  savedRenderers?: SavedRenderer[];
  onForgetRenderer?: (url: string) => Promise<void>;
}

function harness({
  zones,
  activeZoneId,
  browserPlayer: bp,
  onDone,
  onEditZone,
  onTransferZone,
  canTransfer,
  groups,
  onCreateGroup,
  savedRenderers,
  onForgetRenderer,
}: HarnessProps) {
  return (
    <DeviceList
      zones={zones}
      activeZoneId={activeZoneId ?? ""}
      discovering={false}
      browserPlayer={bp ?? browserPlayer()}
      onSelectZone={() => {}}
      onDiscover={() => {}}
      onOpenConnect={() => {}}
      onTransferZone={onTransferZone}
      canTransfer={canTransfer}
      onDone={onDone}
      onEditZone={onEditZone ?? (() => {})}
      groups={groups ?? []}
      onCreateGroup={onCreateGroup ?? (async () => undefined)}
      onDeleteGroup={async () => true}
      onRelinkGroup={async () => true}
      onSetZoneVolume={async () => undefined}
      savedRenderers={savedRenderers}
      onForgetRenderer={onForgetRenderer}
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

  it("offers a Group action only on sender-capable speakers", async () => {
    await render(
      harness({
        zones: [
          songcastZone("openhome:lead", "Kitchen", { sender: true, receiver: true }),
          songcastZone("openhome:follow", "Office", { receiver: true }),
          zone("uuid:plain", "Hallway"),
        ],
      }),
    );
    await act(flush);
    // The clicked zone leads a Songcast group, so only senders get the grouping
    // action: a receiver-only speaker (still offered as a follower in the picker)
    // and a plain UPnP renderer have none — absence is the message.
    expect(container.querySelector('[aria-label="Group Kitchen with other speakers"]')).toBeTruthy();
    expect(container.querySelector('[aria-label="Group Office with other speakers"]')).toBeNull();
    expect(container.querySelector('[aria-label^="Group Hallway"]')).toBeNull();
  });

  it("renders existing groups in the device list and hides grouped member rows", async () => {
    await render(
      harness({
        zones: [
          songcastZone("openhome:lead", "Kitchen", { sender: true }),
          songcastZone("openhome:follow", "Office", { receiver: true }),
          zone("uuid:other", "Living Room"),
        ],
        groups: [
          makeGroup("songcast:1", "Kitchen + Office", "openhome:lead", [
            ["openhome:lead", "Kitchen", true],
            ["openhome:follow", "Office", false],
          ]),
        ],
      }),
    );
    await act(flush);
    // Group appears as an output row in the remote list (no separate "Groups" heading above This device).
    expect(container.textContent).toContain("Kitchen + Office");
    expect(container.textContent).toContain("Living Room");
    // Individual grouped members do not appear as standalone rows.
    expect(container.querySelector('[aria-label="Edit Kitchen"]')).toBeNull();
    expect(container.querySelector('[aria-label="Edit Office"]')).toBeNull();
    expect(container.querySelector('[aria-label="Edit Living Room"]')).toBeTruthy();
  });

  it("opens the grouping picker listing only ungrouped Songcast receivers", async () => {
    await render(
      harness({
        zones: [
          songcastZone("openhome:lead", "Kitchen", { sender: true, receiver: true }),
          songcastZone("openhome:follow", "Office", { receiver: true }),
          songcastZone("openhome:other-lead", "Den", { sender: true, receiver: true }),
          songcastZone("openhome:grouped", "Bedroom", { receiver: true }),
        ],
        groups: [
          makeGroup("songcast:1", "Den + Bedroom", "openhome:other-lead", [
            ["openhome:other-lead", "Den", true],
            ["openhome:grouped", "Bedroom", false],
          ]),
        ],
      }),
    );
    await act(flush);
    const grp = container.querySelector<HTMLButtonElement>('[aria-label="Group Kitchen with other speakers"]');
    expect(grp).toBeTruthy();
    await act(async () => {
      grp!.click();
      await flush();
    });
    // The picker states the group type once and offers the ungrouped receiver (Office);
    // the already-grouped Bedroom is not listed.
    expect(container.textContent).toContain("Songcast endpoints");
    expect(container.textContent).toContain("Office");
    expect(container.textContent).not.toContain("Bedroom");
  });

  it("creates a group from the leader and the selected candidates", async () => {
    const created: Array<[string[], string]> = [];
    await render(
      harness({
        zones: [
          songcastZone("openhome:lead", "Kitchen", { sender: true, receiver: true }),
          songcastZone("openhome:follow", "Office", { receiver: true }),
        ],
        onCreateGroup: async (memberZoneIds, leaderZoneId) => {
          created.push([memberZoneIds, leaderZoneId ?? ""]);
          return makeGroup("songcast:new", "Kitchen + Office", leaderZoneId ?? "openhome:lead", []);
        },
      }),
    );
    await act(flush);
    const grp = container.querySelector<HTMLButtonElement>('[aria-label="Group Kitchen with other speakers"]');
    await act(async () => {
      grp!.click();
      await flush();
    });
    const office = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Office"),
    );
    expect(office).toBeTruthy();
    await act(async () => {
      office!.click();
      await flush();
    });
    const createBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Create group"),
    );
    expect(createBtn).toBeTruthy();
    await act(async () => {
      createBtn!.click();
      await flush();
    });
    expect(created.length).toBe(1);
    expect(created[0][0]).toEqual(["openhome:lead", "openhome:follow"]);
    expect(created[0][1]).toEqual("openhome:lead");
  });

  it("pins the currently connected output to the top above This device", async () => {
    await render(
      harness({
        zones: [
          zone("uuid:wiim", "Living Room Wiim"),
          zone("uuid:office", "Office Wiim"),
        ],
        activeZoneId: "uuid:wiim",
      }),
    );
    await act(flush);
    const text = container.textContent ?? "";
    expect(text.indexOf("Living Room Wiim")).toBeLessThan(text.indexOf("This device"));
    expect(text.indexOf("This device")).toBeLessThan(text.indexOf("Office Wiim"));
  });

  it("shows offline saved renderers as removable rows, and a forget action on live manual zones", async () => {
    const forgot: string[] = [];
    const offline = { url: "http://192.168.68.71:51786/description.xml", zoneId: null };
    const live = { url: "http://192.168.1.10/uuid%3Aspk.xml", zoneId: "uuid:spk" };
    await render(
      harness({
        zones: [zone("uuid:spk", "Living Room")],
        savedRenderers: [offline, live],
        onForgetRenderer: async (url) => {
          forgot.push(url);
        },
      }),
    );
    await act(flush);
    // The unreachable entry is visible and labelled, even though it is not a zone.
    expect(container.textContent).toContain("192.168.68.71:51786");
    expect(container.textContent).toContain("Not reachable");
    const forgetOffline = container.querySelector<HTMLButtonElement>(
      '[aria-label="Forget 192.168.68.71:51786"]',
    );
    expect(forgetOffline).toBeTruthy();
    await act(async () => {
      forgetOffline!.click();
      await flush();
    });
    // The live manually-added zone gets its own forget action next to edit.
    const forgetLive = container.querySelector<HTMLButtonElement>('[aria-label="Forget Living Room"]');
    expect(forgetLive).toBeTruthy();
    await act(async () => {
      forgetLive!.click();
      await flush();
    });
    expect(forgot).toEqual([offline.url, live.url]);
  });
});