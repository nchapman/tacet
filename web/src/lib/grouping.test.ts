import { describe, expect, it } from "vitest";
import type { Group, ZoneSnapshot } from "@/api/types";
import { computeRelativeGroupVolumes, groupAverageVolume } from "./grouping";

function zone(zoneId: string, volume: number): ZoneSnapshot {
  return {
    zoneId,
    volume,
    renderer: { id: zoneId, name: zoneId },
  } as ZoneSnapshot;
}

const group: Group = {
  id: "songcast:1",
  name: "Kitchen + Office",
  technology: "songcast",
  leaderZoneId: "a",
  members: [
    { zoneId: "a", deviceIdentity: "a", name: "Kitchen", leader: true },
    { zoneId: "b", deviceIdentity: "b", name: "Office", leader: false },
  ],
};

describe("Sonos-style relative group volume", () => {
  it("computes the rounded average volume of live members", () => {
    expect(groupAverageVolume(group, [zone("a", 40), zone("b", 80)])).toBe(60);
    expect(groupAverageVolume(group, [zone("a", 55), zone("b", 100)])).toBe(78);
    expect(groupAverageVolume(group, [])).toBe(0);
  });

  it("shifts every member by the same delta to preserve balance", () => {
    const zones = [zone("a", 40), zone("b", 80)]; // avg 60
    expect(computeRelativeGroupVolumes(group, zones, 50)).toEqual([
      { zoneId: "a", volume: 30 },
      { zoneId: "b", volume: 70 },
    ]);
    expect(computeRelativeGroupVolumes(group, zones, 75)).toEqual([
      { zoneId: "a", volume: 55 },
      { zoneId: "b", volume: 95 },
    ]);
  });

  it("clamps individual members at 0 and 100 while shifting others", () => {
    const zones = [zone("a", 20), zone("b", 80)]; // avg 50
    expect(computeRelativeGroupVolumes(group, zones, 20)).toEqual([
      { zoneId: "a", volume: 0 },
      { zoneId: "b", volume: 50 },
    ]);
    expect(computeRelativeGroupVolumes(group, zones, 80)).toEqual([
      { zoneId: "a", volume: 50 },
      { zoneId: "b", volume: 100 },
    ]);
  });

  it("brings all members to 0 or 100 at the slider extremes", () => {
    const zones = [zone("a", 20), zone("b", 80)];
    expect(computeRelativeGroupVolumes(group, zones, 0)).toEqual([
      { zoneId: "a", volume: 0 },
      { zoneId: "b", volume: 0 },
    ]);
    expect(computeRelativeGroupVolumes(group, zones, 100)).toEqual([
      { zoneId: "a", volume: 100 },
      { zoneId: "b", volume: 100 },
    ]);
  });
});
