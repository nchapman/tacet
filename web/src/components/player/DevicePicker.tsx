import { ArrowRightLeft, Laptop, Pencil, Plus, RefreshCw, Users, Volume2 } from "lucide-react";
import { useState } from "react";
import { audioQualityStop } from "@/api/format";
import type { Group, ZoneSnapshot } from "@/api/types";
import { Button } from "@/components/ui/button";
import { deviceIconComponent } from "@/lib/deviceIcons";
import { GroupPicker } from "@/components/player/GroupPicker";
import { GroupRows } from "@/components/player/GroupRows";
import type { BrowserPlayerController } from "@/hooks/useBrowserPlayer";
import { canFollowSongcast, canLeadSongcast } from "@/lib/grouping";
import { localPlayerLabel } from "@/lib/platform";
import { cn } from "@/lib/utils";

interface DeviceListProps {
  zones: ZoneSnapshot[];
  activeZoneId: string;
  discovering: boolean;
  browserPlayer: BrowserPlayerController;
  onSelectZone: (zoneId: string) => void;
  onDiscover: () => void;
  onOpenConnect: () => void;
  /** Move playback from the active zone to the picked zone; resolves false on failure. */
  onTransferZone?: (toZoneId: string) => Promise<boolean>;
  /** True when the active zone holds Tacet-controlled playback that can be moved. */
  canTransfer?: boolean;
  onDone?: () => void;
  /**
   * Opens the device edit dialog (the sole audio-quality control) for a row.
   * The host closes its surface (popover/panel) before invoking this so the
   * Radix dialog never renders inside another floating layer — same pattern
   * as onOpenConnect + onDone.
   */
  onEditZone: (zone: ZoneSnapshot, isLocal: boolean) => void;
  /** Existing Songcast groups, rendered as output rows and managed inline. */
  groups: Group[];
  onCreateGroup: (memberZoneIds: string[], leaderZoneId?: string, name?: string) => Promise<Group | undefined>;
  onDeleteGroup: (groupId: string) => Promise<boolean>;
  onRelinkGroup: (groupId: string) => Promise<boolean>;
  onSetZoneVolume: (zoneId: string, vol: number) => Promise<unknown>;
}

/**
 * Spotify Connect-style output selector listing UPnP renderers and the local
 * browser player endpoint, with network scan and manual URL actions.
 * Audio quality lives in the device edit dialog opened via onEditZone.
 */
export function DeviceList({
  zones,
  activeZoneId,
  discovering,
  browserPlayer,
  onSelectZone,
  onDiscover,
  onOpenConnect,
  onTransferZone,
  canTransfer,
  onDone,
  onEditZone,
  groups,
  onCreateGroup,
  onDeleteGroup,
  onRelinkGroup,
  onSetZoneVolume,
}: DeviceListProps) {
  const [transferringId, setTransferringId] = useState<string | null>(null);
  const [groupingZoneId, setGroupingZoneId] = useState<string | null>(null);

  const runTransfer = async (toZoneId: string) => {
    if (!onTransferZone || transferringId) return;
    setTransferringId(toZoneId);
    try {
      if (await onTransferZone(toZoneId)) onDone?.();
    } finally {
      setTransferringId(null);
    }
  };

  const transferButton = (zoneId: string, name: string) => (
    <button
      type="button"
      disabled={transferringId !== null}
      onClick={(e) => {
        e.stopPropagation();
        void runTransfer(zoneId);
      }}
      className={cn(
        "flex h-7 w-7 shrink-0 items-center justify-center rounded-lg transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-default",
        transferringId === zoneId ? "text-emerald-300" : "text-muted-foreground hover:bg-white/10 hover:text-foreground",
      )}
      title={`Move playback to ${name}`}
      aria-label={`Move playback to ${name}`}
    >
      {transferringId === zoneId ? <RefreshCw className="h-3.5 w-3.5 animate-spin" /> : <ArrowRightLeft className="h-3.5 w-3.5" />}
    </button>
  );

  const editButton = (name: string, zone: ZoneSnapshot, isLocal: boolean) => (
    <button
      type="button"
      onClick={() => {
        // Close the host surface first (popover / devices panel) so the modal
        // dialog is never nested inside another Radix floating layer.
        onDone?.();
        onEditZone(zone, isLocal);
      }}
      title="Edit device"
      aria-label={`Edit ${name}`}
      className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
    >
      <Pencil className="h-3.5 w-3.5" />
    </button>
  );

  const ownLocalZoneIds = new Set<string>(browserPlayer.ownZoneIds ?? []);
  if (browserPlayer.zoneId) ownLocalZoneIds.add(browserPlayer.zoneId);
  if (browserPlayer.enabled && browserPlayer.expectedZoneId) ownLocalZoneIds.add(browserPlayer.expectedZoneId);
  const remoteZones = zones.filter((z) => !ownLocalZoneIds.has(z.zoneId));
  const browserZone = browserPlayer.zoneId ? zones.find((z) => z.zoneId === browserPlayer.zoneId) : undefined;
  const browserQualityStop = browserZone ? audioQualityStop(browserZone.audioQuality) : null;
  const browserNonOriginal = Boolean(browserZone?.audioQuality && browserZone.audioQuality !== "original");

  // Grouping mode: pick followers for one leader among Songcast receivers that
  // are not already grouped. Only compatible speakers are offered (GroupPicker).
  const groupedZoneIds = new Set(groups.flatMap((g) => g.members.map((m) => m.zoneId)));
  const groupingLeader = groupingZoneId ? zones.find((z) => z.zoneId === groupingZoneId) : undefined;
  const groupCandidates = groupingLeader
    ? zones.filter(
        (z) =>
          canFollowSongcast(z) &&
          !groupedZoneIds.has(z.zoneId) &&
          z.zoneId !== groupingLeader.zoneId &&
          !ownLocalZoneIds.has(z.zoneId),
      )
    : [];

  if (groupingLeader) {
    return (
      <GroupPicker
        leader={groupingLeader}
        candidates={groupCandidates}
        onCreate={async (memberZoneIds, leaderZoneId) => {
          const created = await onCreateGroup(memberZoneIds, leaderZoneId);
          return Boolean(created);
        }}
        onCancel={() => setGroupingZoneId(null)}
      />
    );
  }

  const groupButton = (zoneId: string, name: string) => (
    <button
      type="button"
      onClick={(e) => {
        e.stopPropagation();
        setGroupingZoneId(zoneId);
      }}
      className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg transition-colors cursor-pointer text-muted-foreground hover:bg-white/10 hover:text-foreground"
      title={`Group ${name} with other speakers`}
      aria-label={`Group ${name} with other speakers`}
    >
      <Users className="h-3.5 w-3.5" />
    </button>
  );

  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center justify-between px-2.5 pt-1.5 pb-1">
        <span className="text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
          Connect to a device
        </span>
        <button
          type="button"
          onClick={onDiscover}
          disabled={discovering}
          className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground transition-colors cursor-pointer disabled:opacity-50"
          title="Scan network for UPnP renderers"
        >
          <RefreshCw className={cn("h-3 w-3", discovering && "animate-spin")} />
          <span>{discovering ? "Scanning" : "Scan"}</span>
        </button>
      </div>

      <GroupRows
        groups={groups}
        zones={zones}
        activeZoneId={activeZoneId}
        onSelectZone={onSelectZone}
        onDone={onDone}
        onDeleteGroup={onDeleteGroup}
        onRelinkGroup={onRelinkGroup}
        onSetZoneVolume={onSetZoneVolume}
      />

      {/* Local browser player endpoint */}
      <div>
        <div
          className={cn(
            "flex w-full items-center gap-1.5 rounded-xl px-2.5 py-2 transition-colors",
            browserPlayer.enabled && browserPlayer.zoneId === activeZoneId
              ? "bg-emerald-500/12 text-emerald-300"
              : "hover:bg-white/[0.06] text-foreground",
          )}
        >
          <button
            type="button"
            disabled={browserPlayer.status === "connecting"}
            onClick={() => {
              if (browserPlayer.enabled && browserPlayer.zoneId) {
                onSelectZone(browserPlayer.zoneId);
                onDone?.();
              } else {
                void browserPlayer.enable(false).then((zid) => {
                  if (zid) onSelectZone(zid);
                  onDone?.();
                });
              }
            }}
            className="flex min-w-0 flex-1 items-center gap-3 text-left cursor-pointer disabled:opacity-50"
          >
            <div
              className={cn(
                "flex h-9 w-9 shrink-0 items-center justify-center rounded-lg",
                browserPlayer.enabled && browserPlayer.zoneId === activeZoneId
                  ? "bg-emerald-500/20 text-emerald-300"
                  : browserZone?.state === "playing"
                    ? "bg-emerald-500/12 text-emerald-400 ring-1 ring-emerald-500/35"
                    : "bg-white/[0.06] text-muted-foreground",
              )}
            >
              {browserZone?.state === "playing" ? (
                <Volume2 className="h-4 w-4 animate-pulse" />
              ) : (
                <Laptop className="h-4 w-4" />
              )}
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-sm font-medium">
                  {browserZone?.renderer?.name || localPlayerLabel}
                </span>
                <span className="shrink-0 rounded-full bg-emerald-500/15 px-1.5 py-0.5 text-[10px] leading-none text-emerald-300">
                  This device
                </span>
                {browserNonOriginal && browserQualityStop && (
                  <span className="shrink-0 rounded bg-white/[0.08] px-1.5 py-0.5 text-[10px] font-mono text-muted-foreground">
                    {browserQualityStop.shortLabel}
                  </span>
                )}
              </div>
              <div className="truncate text-xs text-muted-foreground">
                {browserPlayer.status === "connecting"
                  ? "Connecting audio…"
                  : browserPlayer.status === "reconnecting"
                    ? "Reconnecting audio…"
                    : browserPlayer.subtitle
                      ? browserPlayer.subtitle
                      : browserPlayer.enabled
                        ? "Ready to play on this device"
                        : "Listen directly on this device"}
              </div>
            </div>
          </button>

          {browserPlayer.enabled && browserZone && (
            <div className="flex shrink-0 items-center">
              {canTransfer && browserZone.zoneId !== activeZoneId && transferButton(browserZone.zoneId, localPlayerLabel)}
              {editButton(localPlayerLabel, browserZone, true)}
            </div>
          )}
        </div>
      </div>

      {/* Discovered UPnP & remote player zones (excluding this machine's local endpoint(s)) */}
      {remoteZones.length > 0 && (
        <div className="my-1 border-t border-white/[0.06] pt-1 space-y-0.5 max-h-80 overflow-y-auto">
          {remoteZones.map((z) => {
              const active = z.zoneId === activeZoneId;
              const playing = z.state === "playing";
              const qStop = audioQualityStop(z.audioQuality);
              const nonOriginal = Boolean(z.audioQuality && z.audioQuality !== "original");
              // Server-owned effective icon (user override ?? protocol default),
              // so cast groups and custom icons render consistently here.
              const DeviceIcon = deviceIconComponent(z.icon);

              return (
                <div key={z.zoneId}>
                  <div
                    className={cn(
                      "flex w-full items-center gap-1.5 rounded-xl px-2.5 py-2 transition-colors",
                      active ? "bg-emerald-500/12 text-emerald-300" : "hover:bg-white/[0.06] text-foreground",
                    )}
                  >
                    <button
                      type="button"
                      onClick={() => {
                        onSelectZone(z.zoneId);
                        onDone?.();
                      }}
                      className="flex min-w-0 flex-1 items-center gap-3 text-left cursor-pointer"
                    >
                      <div
                        className={cn(
                          "flex h-9 w-9 shrink-0 items-center justify-center rounded-lg",
                          active
                            ? "bg-emerald-500/20 text-emerald-300"
                            : playing
                              ? "bg-emerald-500/12 text-emerald-400 ring-1 ring-emerald-500/35"
                              : "bg-white/[0.06] text-muted-foreground",
                        )}
                      >
                        {playing ? (
                          <Volume2 className="h-4 w-4 animate-pulse" />
                        ) : (
                          <DeviceIcon className="h-4 w-4" />
                        )}
                      </div>
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <span className="truncate text-sm font-medium">{z.renderer.name}</span>
                          {nonOriginal && (
                            <span className="shrink-0 rounded bg-white/[0.08] px-1.5 py-0.5 text-[10px] font-mono text-muted-foreground">
                              {qStop.shortLabel}
                            </span>
                          )}
                        </div>
                        <div className="truncate text-xs text-muted-foreground">
                          {z.renderer.model ||
                            (z.renderer.kind === "openhome"
                              ? "OpenHome"
                              : (z.renderer.kind || "upnp").toUpperCase())}
                        </div>
                      </div>
                    </button>

                    <div className="flex shrink-0 items-center">
                      {canLeadSongcast(z) && groupButton(z.zoneId, z.renderer.name)}
                      {canTransfer && !active && transferButton(z.zoneId, z.renderer.name)}
                      {editButton(z.renderer.name, z, false)}
                    </div>
                  </div>
                </div>
              );
            })}
        </div>
      )}

      {zones.length === 0 && !browserPlayer.enabled && (
        <p className="px-2.5 py-3 text-xs text-muted-foreground">
          No UPnP renderers discovered yet. Tap Scan, connect by URL, or listen on this device.
        </p>
      )}

      <div className="mt-1 border-t border-white/[0.06] pt-1.5">
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="w-full justify-start text-xs text-muted-foreground hover:text-foreground"
          onClick={() => {
            onDone?.();
            onOpenConnect();
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          Connect renderer by URL…
        </Button>
      </div>
    </div>
  );
}