import { Plus, RefreshCw, Speaker } from "lucide-react";
import { fmtCount } from "@/api/format";
import type { ZoneSnapshot } from "@/api/types";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

interface PlaybackDevicesSectionProps {
  zones: ZoneSnapshot[];
  discovering: boolean;
  onDiscover: () => void;
  onOpenConnect: () => void;
}

export function PlaybackDevicesSection({
  zones,
  discovering,
  onDiscover,
  onOpenConnect,
}: PlaybackDevicesSectionProps) {
  return (
    <SettingsCard>
      <SettingsSectionHeader
        icon={<Speaker className="h-5 w-5" />}
        iconClassName="bg-violet-400/10 text-violet-300 border-violet-400/20"
        title="Playback Devices"
        subtitle={`${fmtCount(zones.length)} ${zones.length === 1 ? "zone" : "zones"} available · monitored automatically`}
        action={
          <div className="flex items-center gap-2">
            <Button type="button" variant="secondary" size="sm" disabled={discovering} onClick={onDiscover}>
              <RefreshCw className={cn("h-3.5 w-3.5", discovering && "animate-spin")} />
              {discovering ? "Scanning…" : "Scan Network"}
            </Button>
            <Button type="button" variant="ghost" size="sm" onClick={onOpenConnect}>
              <Plus className="h-3.5 w-3.5" />
              Connect URL
            </Button>
          </div>
        }
      />

      <div className="border-t border-white/[0.06] pt-3">
        {zones.length === 0 ? (
          <p className="text-xs text-muted-foreground py-1">
            No playback devices found on the network yet. Click Scan Network or Connect URL to add one.
          </p>
        ) : (
          <ul className="divide-y divide-white/[0.05]">
            {zones.map((z) => {
              const isPlaying = z.state === "playing";
              const isPaused = z.state === "paused";
              const kindLabel =
                z.renderer.kind === "player"
                  ? "Remote Player"
                  : z.renderer.kind === "cast"
                    ? "Google Cast"
                    : z.renderer.kind === "openhome"
                      ? "OpenHome"
                      : "UPnP / DLNA";
              const model = [z.renderer.manufacturer, z.renderer.model].filter(Boolean).join(" ");
              const meta = [kindLabel, model, z.renderer.host].filter(Boolean).join(" · ");
              return (
                <li key={z.zoneId} className="flex items-center justify-between gap-3 py-2.5 first:pt-1 last:pb-0">
                  <div className="min-w-0">
                    <div className="truncate text-sm font-medium text-white">{z.renderer.name}</div>
                    <div className="truncate text-xs text-muted-foreground">{meta}</div>
                  </div>
                  <span className="shrink-0 inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                    <span
                      className={cn(
                        "h-1.5 w-1.5 rounded-full",
                        isPlaying ? "bg-emerald-400" : isPaused ? "bg-white/60" : "bg-white/30",
                      )}
                    />
                    {isPlaying ? "Playing" : isPaused ? "Paused" : "Ready"}
                  </span>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </SettingsCard>
  );
}
