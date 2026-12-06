import { useState } from "react";
import { ChevronDown, ChevronRight, RefreshCw, Users, X } from "lucide-react";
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
  onSetZoneVolume: (zoneId: string, vol: number) => Promise<unknown>;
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
  onSetZoneVolume,
}: GroupRowsProps) {
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  // Per-member volume drafts: a controlled Slider only moves while `onValueChange`
  // updates the value it renders, so track each in-flight drag and fall back to the
  // server volume when idle (mirrors PlayerBar's `volDraft` pattern).
  const [volDrafts, setVolDrafts] = useState<Record<string, number>>({});

  if (groups.length === 0) return null;

  return (
    <div className="mb-1">
      <div className="px-2.5 pt-1.5 pb-1 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
        Groups
      </div>
      <div className="space-y-0.5">
        {groups.map((g) => {
          const active = g.leaderZoneId === activeZoneId;
          const expanded = expandedId === g.id;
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
                    <div className="flex items-center gap-1.5">
                      <span className="truncate text-sm font-medium">{label}</span>
                      <span className="shrink-0 rounded-full bg-white/[0.08] px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground">
                        {g.members.length}
                      </span>
                    </div>
                    <div className="truncate text-xs text-muted-foreground">Songcast group</div>
                  </div>
                </button>
                <button
                  type="button"
                  onClick={() => setExpandedId(expanded ? null : g.id)}
                  aria-label={expanded ? "Collapse group" : "Expand group"}
                  aria-expanded={expanded}
                  className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
                >
                  {expanded ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
                </button>
              </div>

              {expanded && (
                <div className="mx-2.5 mb-1 space-y-2 rounded-xl bg-white/[0.03] px-3 py-2">
                  {g.members.map((m) => {
                    const z = memberZone(zones, m.zoneId);
                    const vol = z?.volume ?? 100;
                    const shown = volDrafts[m.zoneId] ?? vol;
                    const displayName = z?.renderer.name || m.name || m.zoneId;
                    return (
                      <div key={m.zoneId} className="flex items-center gap-2">
                        <span
                          className="w-24 shrink-0 truncate text-xs text-muted-foreground"
                          title={m.leader ? `${displayName} (leader)` : displayName}
                        >
                          {m.leader ? "★ " : ""}
                          {displayName}
                        </span>
                        <Slider
                          value={[shown]}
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
                        <span className="w-8 shrink-0 text-right text-[11px] tabular-nums text-muted-foreground">
                          {shown}
                        </span>
                      </div>
                    );
                  })}
                  <div className="flex items-center justify-between gap-2 pt-1">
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
                          if (await onDeleteGroup(g.id)) setExpandedId(null);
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
      </div>
    </div>
  );
}