import { useState } from "react";
import { Check, ChevronLeft, Users } from "lucide-react";
import type { ZoneSnapshot } from "@/api/types";
import { Button } from "@/components/ui/button";
import { deviceIconComponent } from "@/lib/deviceIcons";
import { SONGCAST_GROUP_LABEL } from "@/lib/grouping";
import { cn } from "@/lib/utils";

interface GroupPickerProps {
  /** The zone that will lead the new group. */
  leader: ZoneSnapshot;
  /** Songcast receivers that can follow the leader (leader and other groups' devices excluded). */
  candidates: ZoneSnapshot[];
  /** Optional pre-selected follower zone ids (when editing an existing group). */
  initialSelected?: string[];
  /** Create or update the group; resolves true on success (the panel then closes itself). */
  onCreate: (memberZoneIds: string[], leaderZoneId: string) => Promise<boolean>;
  onCancel: () => void;
}

/**
 * Multi-select panel for grouping one output with other Songcast speakers.
 * Only compatible speakers are listed, under a single clear label; tap rows to
 * toggle them into the group. Nothing incompatible is shown — no disabled rows.
 */
export function GroupPicker({
  leader,
  candidates,
  initialSelected,
  onCreate,
  onCancel,
}: GroupPickerProps) {
  const [selected, setSelected] = useState<ReadonlySet<string>>(
    () => new Set(initialSelected ?? []),
  );
  const [creating, setCreating] = useState(false);
  const isEditing = Boolean(initialSelected && initialSelected.length > 0);

  const toggle = (zoneId: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(zoneId)) next.delete(zoneId);
      else next.add(zoneId);
      return next;
    });
  };

  const create = async () => {
    if (selected.size === 0 || creating) return;
    setCreating(true);
    try {
      if (await onCreate([leader.zoneId, ...selected], leader.zoneId)) onCancel();
    } finally {
      setCreating(false);
    }
  };

  const LeaderIcon = deviceIconComponent(leader.icon);

  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center gap-2 px-2 pt-1.5 pb-1">
        <button
          type="button"
          onClick={onCancel}
          aria-label="Back to devices"
          className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground cursor-pointer"
        >
          <ChevronLeft className="h-4 w-4" />
        </button>
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-medium">Group speakers</div>
          <div className="truncate text-[11px] text-muted-foreground">{SONGCAST_GROUP_LABEL}</div>
        </div>
      </div>

      {/* Leader speaker row */}
      <div className="flex w-full items-center gap-3 rounded-xl bg-emerald-500/12 px-2.5 py-2 text-emerald-300">
        <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-emerald-500/20 text-emerald-300">
          <LeaderIcon className="h-4 w-4" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5">
            <span className="truncate text-sm font-medium">{leader.renderer.name}</span>
            <span className="shrink-0 rounded-full bg-emerald-500/20 px-1.5 py-0.5 text-[10px] leading-none text-emerald-300">
              Leader
            </span>
          </div>
          <div className="truncate text-xs text-muted-foreground">
            {leader.renderer.model || "Songcast speaker"}
          </div>
        </div>
        <Check className="h-4 w-4 shrink-0 text-emerald-300" />
      </div>

      {candidates.length === 0 ? (
        <p className="mt-1 border-t border-white/[0.06] px-2.5 py-3 text-xs text-muted-foreground">
          No other Songcast speakers available. Scan for devices, or ungroup one first.
        </p>
      ) : (
        <div className="mt-1 border-t border-white/[0.06] pt-1 max-h-72 space-y-0.5 overflow-y-auto">
          {candidates.map((z) => {
            const picked = selected.has(z.zoneId);
            const DeviceIcon = deviceIconComponent(z.icon);
            return (
              <button
                key={z.zoneId}
                type="button"
                onClick={() => toggle(z.zoneId)}
                aria-pressed={picked}
                className={cn(
                  "flex w-full items-center gap-3 rounded-xl px-2.5 py-2 text-left transition-colors cursor-pointer",
                  picked ? "bg-emerald-500/12 text-emerald-300" : "hover:bg-white/[0.06] text-foreground",
                )}
              >
                <div
                  className={cn(
                    "flex h-9 w-9 shrink-0 items-center justify-center rounded-lg",
                    picked ? "bg-emerald-500/20 text-emerald-300" : "bg-white/[0.06] text-muted-foreground",
                  )}
                >
                  <DeviceIcon className="h-4 w-4" />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium">{z.renderer.name}</div>
                  <div className="truncate text-xs text-muted-foreground">
                    {z.renderer.model || "Songcast speaker"}
                  </div>
                </div>
                {picked && <Users className="h-4 w-4 shrink-0 text-emerald-300" />}
              </button>
            );
          })}
        </div>
      )}

      <div className="mt-1 border-t border-white/[0.06] pt-1.5">
        <Button
          type="button"
          size="sm"
          className="w-full justify-center"
          disabled={selected.size === 0 || creating}
          onClick={() => void create()}
        >
          {creating
            ? isEditing
              ? "Updating…"
              : "Grouping…"
            : selected.size === 0
              ? "Select speakers to add"
              : `${isEditing ? "Update" : "Create"} group · ${selected.size + 1} speakers`}
        </Button>
      </div>
    </div>
  );
}