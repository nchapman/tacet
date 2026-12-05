import type { ZoneSnapshot } from "@/api/types";

/**
 * Control-protocol families we can group devices by. Multi-room support works
 * differently per family (native Cast groups, OpenHome oohm aggregation,
 * server-synced playback for plain UPnP), so anything grouping-aware should
 * key off this rather than raw `renderer.kind` strings.
 */
export type ProtocolGroup = "cast" | "openhome" | "linkplay" | "upnp" | "player" | "other";

export interface ProtocolGroupMeta {
  group: ProtocolGroup;
  /** Display label, also the sort key for group sections. */
  label: string;
  /** One-line note about how grouping works for this family. */
  groupingHint: string;
}

export const PROTOCOL_GROUPS: Record<ProtocolGroup, ProtocolGroupMeta> = {
  cast: {
    group: "cast",
    label: "Chromecast / Google Cast",
    groupingHint: "Grouped natively by Google Home",
  },
  openhome: {
    group: "openhome",
    label: "OpenHome",
    groupingHint: "Native multi-room grouping",
  },
  linkplay: {
    group: "linkplay",
    label: "Linkplay / WiiM",
    groupingHint: "Native queue; vendor multi-room API",
  },
  upnp: {
    group: "upnp",
    label: "UPnP / DLNA",
    groupingHint: "Synced playback",
  },
  player: {
    group: "player",
    label: "Remote Player",
    groupingHint: "Synced playback",
  },
  other: {
    group: "other",
    label: "Other",
    groupingHint: "Managed individually",
  },
};

/** Map a renderer kind to its protocol family; unknown kinds fall back to "other". */
export function protocolGroupOf(kind: string): ProtocolGroup {
  switch (kind) {
    case "cast":
    case "openhome":
    case "upnp":
    case "player":
      return kind;
    default:
      return "other";
  }
}

/** Older snapshots may omit `kind`; the zone-id prefix carries the same signal. */
const ZONE_ID_PREFIX_GROUPS: Record<string, ProtocolGroup> = {
  cast: "cast",
  openhome: "openhome",
  player: "player",
  upnp: "upnp",
  uuid: "upnp",
};

export function protocolGroupOfZone(zone: ZoneSnapshot): ProtocolGroup {
  // Vendor capability extensions take precedence over the discovery profile:
  // a Linkplay-promoted device groups by its vendor mechanism, not plain DLNA.
  if (zone.renderer.vendorProtocol === "linkplay") return "linkplay";
  if (zone.renderer.kind) return protocolGroupOf(zone.renderer.kind);
  const prefix = zone.zoneId.split(":")[0]?.toLowerCase() ?? "";
  return ZONE_ID_PREFIX_GROUPS[prefix] ?? "other";
}

export interface ProtocolZoneGroup {
  meta: ProtocolGroupMeta;
  /** Zones of this protocol, sorted alphabetically by device name. */
  zones: ZoneSnapshot[];
}

/**
 * Group zones by control protocol. Empty groups are omitted; groups and the
 * devices within each are sorted alphabetically by display name.
 */
export function groupZonesByProtocol(zones: ZoneSnapshot[]): ProtocolZoneGroup[] {
  const byGroup = new Map<ProtocolGroup, ZoneSnapshot[]>();
  for (const zone of zones) {
    const group = protocolGroupOfZone(zone);
    const bucket = byGroup.get(group);
    if (bucket) bucket.push(zone);
    else byGroup.set(group, [zone]);
  }
  const nameOf = (z: ZoneSnapshot) => z.renderer.name || z.zoneId;
  return [...byGroup.entries()]
    .map(([group, bucket]) => ({
      meta: PROTOCOL_GROUPS[group],
      zones: bucket.sort((a, b) => nameOf(a).localeCompare(nameOf(b), undefined, { sensitivity: "base" })),
    }))
    .sort((a, b) => a.meta.label.localeCompare(b.meta.label, undefined, { sensitivity: "base" }));
}
