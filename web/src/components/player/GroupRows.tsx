import { useState } from "react";
import { ChevronDown, ChevronRight, Plus, RefreshCw, Users, Volume1, Volume2, VolumeX, X } from "lucide-react";
import type { Group, ZoneSnapshot } from "@/api/types";
import { Slider } from "@/components/ui/slider";
import { groupRowLabel, memberZone } from "@/lib/grouping";
import { cn } from "@/lib/utils";

interface GroupRowsProps {
  groups: Group[];
  zones: ZoneSnapshot[];
  activeZoneId: string;
  /** Selecting a group makes its leader the active output (followers follow via Songcast). */
  onSelectZone: (zoneId: string) => void;
  onDone?: () => void;
  onDeleteGroup: (groupId: string) => Promise<boolean>;
  onRelinkGroup: (groupId: string) => Promise<boolean>;
  onEditGroup?: (group: Group) => void;
  onRemoveMember?: (group: Group, zoneId: string) => Promise<boolean>;
  onSetZoneVolume: (zoneId: string, vol: number) => Promise<unknown>;
  onSetZoneMute?: (zoneId: string, muted: boolean) => Promise<unknown>;
  /** Expanded state is owned by the host so it survives a group moving between
   *  the pinned (active) and inactive lists when its membership is edited. */
  expandedLeaderId?: string | null;
  onExpandedLeaderIdChange?: (leaderZoneId: string | null) => void;
}

/**
 * Existing Songcast groups rendered as ordinary output rows (named after their
 * members). Selecting a row plays to its leader; the chevron expands per-member
 * volume plus re-link and ungroup actions.
 */
export function GroupRows({
  groups,
  zones,
  activeZoneId,
  onSelectZone,
  onDone,
  onDeleteGroup,
  onRelinkGroup,
  onEditGroup,
  onRemoveMember,
  onSetZoneVolume,
  onSetZoneMute,
  expandedLeaderId: controlledLeaderId,
  onExpandedLeaderIdChange,
}: GroupRowsProps) {
  // Tracked by leader zone rather than group id: editing membership (remove/add
  // speaker) replaces the group with a new id, and the drawer must stay open.
  // Falls back to local state when the host does not control it.
  const [localLeaderId, setLocalLeaderId] = useState<string | null>(null);
  const expandedLeaderId = controlledLeaderId !== undefined ? controlledLeaderId : localLeaderId;
  const setExpandedLeaderId = (id: string | null) => {
    setLocalLeaderId(id);
    onExpandedLeaderIdChange?.(id);
  };
  const [busyId, setBusyId] = useState<string | null>(null);
  // Per-member volume drafts: a controlled Slider only moves while `onValueChange`
  // updates the value it renders, so track each in-flight drag and fall back to the
  // server volume when idle (mirrors PlayerBar's `volDraft` pattern).
  const [volDrafts, setVolDrafts] = useState<Record<string, number>>({});

  if (groups.length === 0) return null;

  return (
    <>
      {groups.map((g) => {
          const active = g.leaderZoneId === activeZoneId;
          const expanded = expandedLeaderId === g.leaderZoneId;
          const label = groupRowLabel(g, zones);
          return (
            <div key={g.id}>
              <div
                className={cn(
                  "flex w-full items-center gap-1.5 rounded-xl px-2.5 py-2 transition-colors",
                  active ? "bg-emerald-500/12 text-emerald-300" : "hover:bg-white/[0.06] text-foreground",
                )}
              >
                <button
                  type="button"
                  onClick={() => {
                    onSelectZone(g.leaderZoneId);
                    onDone?.();
                  }}
                  className="flex min-w-0 flex-1 items-center gap-3 text-left cursor-pointer"
                >
                  <div
                    className={cn(
                      "flex h-9 w-9 shrink-0 items-center justify-center rounded-lg",
                      active ? "bg-emerald-500/20 text-emerald-300" : "bg-white/[0.06] text-muted-foreground",
                    )}
                  >
                    <Users className="h-4 w-4" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium">{label}</div>
                    <div className="truncate text-xs text-muted-foreground">
                      Songcast group · {g.members.length} speakers
                    </div>
                  </div>
                </button>
                <button
                  type="button"
                  onClick={() => setExpandedLeaderId(expanded ? null : g.leaderZoneId)}
                  aria-label={expanded ? "Collapse group" : "Expand group"}
                  aria-expanded={expanded}
                  className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
                >
                  {expanded ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
                </button>
              </div>

              {expanded && (
                <div className="mx-2 mb-1.5 mt-1 space-y-3 rounded-xl bg-white/[0.04] px-3 py-2.5">
                  {g.members.map((m) => {
                    const z = memberZone(zones, m.zoneId);
                    const vol = z?.volume ?? 100;
                    const muted = Boolean(z?.muted);
                    const shown = volDrafts[m.zoneId] ?? vol;
                    const displayName = z?.renderer.name || m.name || m.zoneId;
                    const VolIcon = muted || shown === 0 ? VolumeX : shown < 50 ? Volume1 : Volume2;
                    return (
                      <div key={m.zoneId} className="space-y-1.5">
                        <div className="flex items-center justify-between gap-2">
                          <span
                            className="min-w-0 truncate text-xs text-muted-foreground"
                            title={m.leader ? `${displayName} (leader)` : displayName}
                          >
                            {m.leader ? "★ " : ""}
                            {displayName}
                          </span>
                          {!m.leader && onRemoveMember && (
                            <button
                              type="button"
                              disabled={busyId === g.id}
                              onClick={async () => {
                                setBusyId(g.id);
                                try {
                                  await onRemoveMember(g, m.zoneId);
                                } finally {
                                  setBusyId(null);
                                }
                              }}
                              aria-label={`Remove ${displayName} from group`}
                              title={`Remove ${displayName} from group`}
                              className="flex h-5 w-5 shrink-0 items-center justify-center rounded text-muted-foreground/70 transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer disabled:opacity-50"
                            >
                              <X className="h-3 w-3" />
                            </button>
                          )}
                        </div>
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            onClick={() => void onSetZoneMute?.(m.zoneId, !muted)}
                            aria-label={muted ? `Unmute ${displayName}` : `Mute ${displayName}`}
                            title={muted ? `Unmute ${displayName}` : `Mute ${displayName}`}
                            className={cn(
                              "flex h-6 w-6 shrink-0 items-center justify-center rounded-md transition-colors cursor-pointer",
                              muted
                                ? "text-emerald-300 bg-emerald-500/15 hover:bg-emerald-500/25"
                                : "text-muted-foreground hover:bg-white/10 hover:text-foreground",
                            )}
                          >
                            <VolIcon className="h-3.5 w-3.5" />
                          </button>
                          <Slider
                            value={[muted ? 0 : shown]}
                            max={100}
                            step={1}
                            onValueChange={([v]) =>
                              setVolDrafts((d) => ({ ...d, [m.zoneId]: v }))
                            }
                            onValueCommit={([v]) => {
                              void onSetZoneVolume(m.zoneId, v);
                              setVolDrafts((d) => {
                                const next = { ...d };
                                delete next[m.zoneId];
                                return next;
                              });
                            }}
                            className="flex-1"
                          />
                        </div>
                      </div>
                    );
                  })}
                  <div className="flex items-center justify-between gap-2 border-t border-white/[0.06] pt-2">
                    {onEditGroup ? (
                      <button
                        type="button"
                        disabled={busyId === g.id}
                        onClick={() => onEditGroup(g)}
                        className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer disabled:opacity-50 disabled:cursor-default"
                        title="Add or remove speakers in this group"
                      >
                        <Plus className="h-3 w-3" />
                        Speakers
                      </button>
                    ) : (
                      <span />
                    )}
                    <button
                      type="button"
                      disabled={busyId === g.id}
                      onClick={async () => {
                        setBusyId(g.id);
                        try {
                          await onRelinkGroup(g.id);
                        } finally {
                          setBusyId(null);
                        }
                      }}
                      className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer disabled:opacity-50 disabled:cursor-default"
                      title="Re-point followers at the leader"
                    >
                      <RefreshCw className={cn("h-3 w-3", busyId === g.id && "animate-spin")} />
                      Re-link
                    </button>
                    <button
                      type="button"
                      disabled={busyId === g.id}
                      onClick={async () => {
                        setBusyId(g.id);
                        try {
                          if (await onDeleteGroup(g.id)) setExpandedLeaderId(null);
                        } finally {
                          setBusyId(null);
                        }
                      }}
                      className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer disabled:opacity-50 disabled:cursor-default"
                      title="Ungroup — followers leave"
                    >
                      <X className="h-3 w-3" />
                      Ungroup
                    </button>
                  </div>
                </div>
              )}
            </div>
          );
        })}
    </>
  );
}