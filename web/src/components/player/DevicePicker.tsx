import { ArrowRightLeft, Laptop, Pencil, Plus, RefreshCw, Users, Volume2, WifiOff, X } from "lucide-react";
import { useState } from "react";
import { audioQualityStop } from "@/api/format";
import type { Group, SavedRenderer, ZoneSnapshot } from "@/api/types";
import { Button } from "@/components/ui/button";
import { deviceIconComponent } from "@/lib/deviceIcons";
import { GroupPicker } from "@/components/player/GroupPicker";
import { GroupRows } from "@/components/player/GroupRows";
import type { BrowserPlayerController } from "@/hooks/useBrowserPlayer";
import { canFollowSongcast, canLeadSongcast } from "@/lib/grouping";
import { localPlayerLabel } from "@/lib/platform";
import { cn } from "@/lib/utils";

/** Human-friendly label for a saved description URL: host, plus the port when
 *  it is not the scheme's default — the part a user recognises. */
function describeSavedUrl(url: string): string {
  try {
    const u = new URL(url);
    return u.port ? `${u.hostname}:${u.port}` : u.hostname;
  } catch {
    return url;
  }
}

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
  onPatchGroup?: (
    groupId: string,
    patch: { addZoneIds?: string[]; removeZoneIds?: string[]; name?: string },
  ) => Promise<Group | undefined>;
  onSetZoneVolume: (zoneId: string, vol: number) => Promise<unknown>;
  onSetZoneMute?: (zoneId: string, muted: boolean) => Promise<unknown>;
  /** Manually added renderers. Offline ones render as "Not reachable" rows so they
   *  stay visible and removable; online ones get a remove action on their zone row. */
  savedRenderers?: SavedRenderer[];
  onForgetRenderer?: (url: string) => Promise<void>;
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
  onPatchGroup,
  onSetZoneVolume,
  onSetZoneMute,
  savedRenderers = [],
  onForgetRenderer,
}: DeviceListProps) {
  const [transferringId, setTransferringId] = useState<string | null>(null);
  // Expanded group drawer, keyed by leader zone so it survives membership edits
  // (delete + recreate yields a new group id) and the group moving between the
  // pinned active slot and the inactive list.
  const [expandedGroupLeaderId, setExpandedGroupLeaderId] = useState<string | null>(null);
  const [groupingTarget, setGroupingTarget] = useState<{
    leaderZoneId: string;
    existingGroup?: Group;
  } | null>(null);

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
  const ungroupedRemoteZones = remoteZones.filter((z) => !groupedZoneIds.has(z.zoneId));
  const activeGroup = groups.find((g) => g.leaderZoneId === activeZoneId);
  const inactiveGroups = activeGroup ? groups.filter((g) => g.id !== activeGroup.id) : groups;
  const activeRemoteZone = activeGroup
    ? undefined
    : ungroupedRemoteZones.find((z) => z.zoneId === activeZoneId);
  const inactiveRemoteZones = activeRemoteZone
    ? ungroupedRemoteZones.filter((z) => z.zoneId !== activeRemoteZone.zoneId)
    : ungroupedRemoteZones;
  const browserPinnedTop = !activeGroup && !activeRemoteZone;
  const groupingLeader = groupingTarget
    ? zones.find((z) => z.zoneId === groupingTarget.leaderZoneId)
    : undefined;
  const editingGroupId = groupingTarget?.existingGroup?.id;
  const otherGroupedZoneIds = new Set(
    groups.filter((g) => g.id !== editingGroupId).flatMap((g) => g.members.map((m) => m.zoneId)),
  );
  const groupCandidates = groupingLeader
    ? zones.filter(
        (z) =>
          canFollowSongcast(z) &&
          !otherGroupedZoneIds.has(z.zoneId) &&
          z.zoneId !== groupingLeader.zoneId &&
          !ownLocalZoneIds.has(z.zoneId),
      )
    : [];

  if (groupingLeader && groupingTarget) {
    const existingGroup = groupingTarget.existingGroup;
    const initialSelected = existingGroup
      ? existingGroup.members.filter((m) => m.zoneId !== groupingLeader.zoneId).map((m) => m.zoneId)
      : undefined;
    return (
      <GroupPicker
        leader={groupingLeader}
        candidates={groupCandidates}
        initialSelected={initialSelected}
        onCreate={async (memberZoneIds, leaderZoneId) => {
          if (existingGroup && onPatchGroup) {
            // Patch in place so the group keeps its id and the drawer stays mounted.
            const before = new Set(
              existingGroup.members.map((m) => m.zoneId).filter((id) => id !== leaderZoneId),
            );
            const after = new Set(memberZoneIds.filter((id) => id !== leaderZoneId));
            const addZoneIds = [...after].filter((id) => !before.has(id));
            const removeZoneIds = [...before].filter((id) => !after.has(id));
            if (addZoneIds.length === 0 && removeZoneIds.length === 0) return true;
            const updated = await onPatchGroup(existingGroup.id, { addZoneIds, removeZoneIds });
            return Boolean(updated);
          }
          const created = await onCreateGroup(memberZoneIds, leaderZoneId);
          return Boolean(created);
        }}
        onCancel={() => setGroupingTarget(null)}
      />
    );
  }

  const groupButton = (zoneId: string, name: string) => (
    <button
      type="button"
      onClick={(e) => {
        e.stopPropagation();
        setGroupingTarget({ leaderZoneId: zoneId });
      }}
      className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg transition-colors cursor-pointer text-muted-foreground hover:bg-white/10 hover:text-foreground"
      title={`Group ${name} with other speakers`}
      aria-label={`Group ${name} with other speakers`}
    >
      <Users className="h-3.5 w-3.5" />
    </button>
  );

  const renderLocalBrowserRow = () => (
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
  );

  const renderRemoteZoneRow = (z: ZoneSnapshot) => {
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
            {onForgetRenderer && savedUrlsByZone.has(z.zoneId) && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  void onForgetRenderer(savedUrlsByZone.get(z.zoneId)!);
                }}
                title={`Forget ${z.renderer.name} (stop reconnecting by URL)`}
                aria-label={`Forget ${z.renderer.name}`}
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        </div>
      </div>
    );
  };

  const handleRemoveMember = async (group: Group, zoneId: string): Promise<boolean> => {
    if (onPatchGroup) {
      const updated = await onPatchGroup(group.id, { removeZoneIds: [zoneId] });
      return Boolean(updated);
    }
    // Fallback for hosts without patch support: dissolve and recreate around the rest.
    const remaining = group.members.map((m) => m.zoneId).filter((id) => id !== zoneId);
    const deleted = await onDeleteGroup(group.id);
    if (!deleted) return false;
    if (remaining.length < 2) return true;
    const created = await onCreateGroup(remaining, group.leaderZoneId);
    return Boolean(created);
  };

  // Saved manual renderers that are not currently connected: shown as dimmed
  // rows (not selectable) with a remove action, so a dead URL never becomes an
  // invisible entry that only logs warnings at startup.
  const offlineRenderers = savedRenderers.filter((s) => !s.zoneId);
  const savedUrlsByZone = new Map(
    savedRenderers.filter((s) => s.zoneId).map((s) => [s.zoneId as string, s.url]),
  );

  const hasOtherOutputs =
    !browserPinnedTop ||
    inactiveGroups.length > 0 ||
    inactiveRemoteZones.length > 0 ||
    offlineRenderers.length > 0;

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

      {/* Currently connected output pinned at the top (Spotify-style) */}
      {activeGroup ? (
        <GroupRows
          groups={[activeGroup]}
          zones={zones}
          activeZoneId={activeZoneId}
          onSelectZone={onSelectZone}
          onDone={onDone}
          onDeleteGroup={onDeleteGroup}
          onRelinkGroup={onRelinkGroup}
          onEditGroup={(g) => setGroupingTarget({ leaderZoneId: g.leaderZoneId, existingGroup: g })}
          onRemoveMember={handleRemoveMember}
          onSetZoneVolume={onSetZoneVolume}
          onSetZoneMute={onSetZoneMute}
          expandedLeaderId={expandedGroupLeaderId}
          onExpandedLeaderIdChange={setExpandedGroupLeaderId}
        />
      ) : activeRemoteZone ? (
        renderRemoteZoneRow(activeRemoteZone)
      ) : (
        renderLocalBrowserRow()
      )}

      {/* Other available outputs */}
      {hasOtherOutputs && (
        <div className="my-1 border-t border-white/[0.06] pt-1 space-y-0.5 max-h-80 overflow-y-auto">
          {!browserPinnedTop && renderLocalBrowserRow()}
          {inactiveGroups.length > 0 && (
            <GroupRows
              groups={inactiveGroups}
              zones={zones}
              activeZoneId={activeZoneId}
              onSelectZone={onSelectZone}
              onDone={onDone}
              onDeleteGroup={onDeleteGroup}
              onRelinkGroup={onRelinkGroup}
              onEditGroup={(g) => setGroupingTarget({ leaderZoneId: g.leaderZoneId, existingGroup: g })}
              onRemoveMember={handleRemoveMember}
              onSetZoneVolume={onSetZoneVolume}
              onSetZoneMute={onSetZoneMute}
              expandedLeaderId={expandedGroupLeaderId}
              onExpandedLeaderIdChange={setExpandedGroupLeaderId}
            />
          )}
          {inactiveRemoteZones.map(renderRemoteZoneRow)}
          {offlineRenderers.map((s) => (
            <div
              key={s.url}
              className="flex w-full items-center gap-1.5 rounded-xl px-2.5 py-2 opacity-60"
              title={`Added by URL: ${s.url}`}
            >
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-white/[0.06] text-muted-foreground">
                <WifiOff className="h-4 w-4" />
              </div>
              <div className="min-w-0 flex-1">
                <div className="truncate text-sm font-medium text-muted-foreground">
                  {describeSavedUrl(s.url)}
                </div>
                <div className="truncate text-xs text-muted-foreground/80">Not reachable · added by URL</div>
              </div>
              {onForgetRenderer && (
                <button
                  type="button"
                  onClick={() => void onForgetRenderer(s.url)}
                  title="Forget this renderer"
                  aria-label={`Forget ${describeSavedUrl(s.url)}`}
                  className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
          ))}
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