import { describe, expect, it } from "vitest";
import type { ZoneSnapshot } from "@/api/types";
import { groupZonesByProtocol, protocolGroupOf, protocolGroupOfZone } from "@/lib/protocols";

function makeZone(zoneId: string, kind: string, name: string, vendorProtocol?: string): ZoneSnapshot {
  return {
    zoneId,
    revision: 1,
    renderer: {
      id: zoneId,
      name,
      location: `http://192.168.1.10/${zoneId}.xml`,
      host: "192.168.1.10",
      kind,
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
      ...(vendorProtocol ? { vendorProtocol } : {}),
    },
    state: "idle",
    positionSec: 0,
    positionUpdatedAt: "2026-11-29T00:00:00Z",
    durationSec: 0,
    volume: 40,
    muted: false,
    shuffle: false,
    repeat: "off",
    queue: [],
    currentIndex: -1,
    gaplessArmed: false,
    eventsActive: false,
  };
}

describe("protocolGroupOf", () => {
  it("maps known kinds to their protocol family", () => {
    expect(protocolGroupOf("cast")).toBe("cast");
    expect(protocolGroupOf("openhome")).toBe("openhome");
    expect(protocolGroupOf("upnp")).toBe("upnp");
    expect(protocolGroupOf("player")).toBe("player");
  });

  it("falls back to other for unknown kinds", () => {
    expect(protocolGroupOf("sonos")).toBe("other");
    expect(protocolGroupOf("")).toBe("other");
  });
});

describe("groupZonesByProtocol", () => {
  it("omits groups with no devices", () => {
    const groups = groupZonesByProtocol([makeZone("cast:1", "cast", "Kitchen")]);
    expect(groups.map((g) => g.meta.group)).toEqual(["cast"]);
  });

  it("sorts groups alphabetically by label", () => {
    const zones = [
      makeZone("uuid:1", "upnp", "Living Room Wiim"),
      makeZone("other:1", "sonos", "Bedroom Speaker"),
      makeZone("cast:1", "cast", "Kitchen Display"),
      makeZone("oh:1", "openhome", "Study"),
      makeZone("player:1", "player", "Mac Chrome"),
    ];
    expect(groupZonesByProtocol(zones).map((g) => g.meta.label)).toEqual([
      "Chromecast / Google Cast",
      "OpenHome",
      "Other",
      "Remote Player",
      "UPnP / DLNA",
    ]);
  });

  it("sorts devices alphabetically within each group, case-insensitively", () => {
    const zones = [
      makeZone("cast:1", "cast", "upstairs speaker"),
      makeZone("cast:2", "cast", "Kitchen Display"),
      makeZone("cast:3", "cast", "bedroom tv"),
    ];
    const [group] = groupZonesByProtocol(zones);
    expect(group.zones.map((z) => z.renderer.name)).toEqual([
      "bedroom tv",
      "Kitchen Display",
      "upstairs speaker",
    ]);
  });

  it("orders each group's devices independently", () => {
    const zones = [
      makeZone("uuid:b", "upnp", "ZB"),
      makeZone("cast:z", "cast", "ZZ Kitchen"),
      makeZone("uuid:a", "upnp", "AA Living Room"),
    ];
    const groups = groupZonesByProtocol(zones);
    expect(
      groups.map((g) => [g.meta.group, g.zones.map((z) => z.renderer.name)]),
    ).toEqual([
      ["cast", ["ZZ Kitchen"]],
      ["upnp", ["AA Living Room", "ZB"]],
    ]);
  });

  it("falls back to zone id when the device name is empty", () => {
    const zones = [makeZone("cast:bbb", "cast", ""), makeZone("cast:aaa", "cast", "Announce")];
    const [group] = groupZonesByProtocol(zones);
    expect(group.zones.map((z) => z.zoneId)).toEqual(["cast:aaa", "cast:bbb"]);
  });

  it("derives the group from the zone-id prefix when kind is missing", () => {
    const zone = makeZone("uuid:ABCD-1", "", "Living Room");
    delete (zone.renderer as { kind?: string }).kind;
    expect(protocolGroupOfZone(zone)).toBe("upnp");
    expect(groupZonesByProtocol([zone]).map((g) => g.meta.group)).toEqual(["upnp"]);
  });

  it("routes vendor-extended devices to their vendor family", () => {
    const wiim = makeZone("uuid:WIIM", "upnp", "Living Room Wiim", "linkplay");
    const plain = makeZone("uuid:OTHER", "upnp", "Z30 PRO");
    const groups = groupZonesByProtocol([wiim, plain]);
    expect(groups.map((g) => [g.meta.group, g.zones.map((z) => z.renderer.name)])).toEqual([
      ["linkplay", ["Living Room Wiim"]],
      ["upnp", ["Z30 PRO"]],
    ]);
  });

  it("orders linkplay between openhome and other by label", () => {
    const zones = [
      makeZone("uuid:1", "upnp", "Plain"),
      makeZone("uuid:2", "upnp", "WiiM", "linkplay"),
      makeZone("oh:1", "openhome", "Linn"),
    ];
    expect(groupZonesByProtocol(zones).map((g) => g.meta.label)).toEqual([
      "Linkplay / WiiM",
      "OpenHome",
      "UPnP / DLNA",
    ]);
  });
});
