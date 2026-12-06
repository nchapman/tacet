import type { Group, ZoneSnapshot } from "@/api/types";

/**
 * Songcast grouping helpers. Grouping is strictly per-technology and only
 * offered to devices that expose an OpenHome Songcast service; everything else
 * (plain UPnP, Cast groups, Linkplay) simply has no grouping action — the
 * absence is the message. See `docs/multi-room-research.md`.
 */

/** A zone can lead a Songcast group when it exposes a Sender service. */
export function canLeadSongcast(zone: ZoneSnapshot): boolean {
  return Boolean(zone.renderer.songcastSender);
}

/** A zone can follow a Songcast leader when it exposes a Receiver service. */
export function canFollowSongcast(zone: ZoneSnapshot): boolean {
  return Boolean(zone.renderer.songcastReceiver);
}

/**
 * A zone participates in tacet-orchestrated grouping when it exposes a Songcast
 * sender or receiver. Only these are offered in the grouping context.
 */
export function isSongcastCapable(zone: ZoneSnapshot): boolean {
  return canLeadSongcast(zone) || canFollowSongcast(zone);
}

/** The single, clear label for the grouping context (stated once where it matters). */
export const SONGCAST_GROUP_LABEL = "Songcast endpoints";

/** Member display names for a group, resolved against live zones (stored name is the fallback). */
export function groupMemberNames(group: Group, zones: ZoneSnapshot[]): string[] {
  return group.members.map((m) => {
    const z = zones.find((zz) => zz.zoneId === m.zoneId);
    return z?.renderer.name || m.name || m.zoneId;
  });
}

/**
 * Output-row label for a group: named after its members ("Kitchen + Office"),
 * since groups are ordinary output rows. Falls back to the group name.
 */
export function groupRowLabel(group: Group, zones: ZoneSnapshot[]): string {
  const names = groupMemberNames(group, zones).filter(Boolean);
  if (names.length === 0) return group.name || "Group";
  if (names.length <= 2) return names.join(" + ");
  return `${names[0]} + ${names[1]} +${names.length - 2}`;
}

/** Live zone for a member id, if still present. */
export function memberZone(zones: ZoneSnapshot[], memberZoneId: string): ZoneSnapshot | undefined {
  return zones.find((z) => z.zoneId === memberZoneId);
}

/** Rounded average volume across all live members of a group (0–100). */
export function groupAverageVolume(group: Group, zones: ZoneSnapshot[]): number {
  const vols = group.members
    .map((m) => memberZone(zones, m.zoneId)?.volume)
    .filter((v): v is number => typeof v === "number");
  if (vols.length === 0) return 0;
  return Math.round(vols.reduce((sum, v) => sum + v, 0) / vols.length);
}

/**
 * Sonos-style relative group volume: shifts every live member by the same delta
 * from the group's current average, preserving their relative balance. Dragging
 * to 0 or 100 brings every member all the way to the floor or ceiling.
 */
export function computeRelativeGroupVolumes(
  group: Group,
  zones: ZoneSnapshot[],
  targetAvg: number,
): Array<{ zoneId: string; volume: number }> {
  const clampedTarget = Math.max(0, Math.min(100, Math.round(targetAvg)));
  const currentAvg = groupAverageVolume(group, zones);
  const delta = clampedTarget - currentAvg;

  const updates: Array<{ zoneId: string; volume: number }> = [];
  for (const m of group.members) {
    const z = memberZone(zones, m.zoneId);
    if (!z) continue;
    const next =
      clampedTarget === 0
        ? 0
        : clampedTarget === 100
          ? 100
          : Math.max(0, Math.min(100, Math.round(z.volume + delta)));
    updates.push({ zoneId: m.zoneId, volume: next });
  }
  return updates;
}