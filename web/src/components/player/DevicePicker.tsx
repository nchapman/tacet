import { ArrowRightLeft, Cast, Laptop, Plus, RefreshCw, SlidersHorizontal, Speaker, Volume2 } from "lucide-react";
import { useState } from "react";
import { AUDIO_QUALITY_STOPS, audioQualityIndex, audioQualityStop, rendererLossyCodec } from "@/api/format";
import type { AudioQuality, ZoneSnapshot } from "@/api/types";
import { Button } from "@/components/ui/button";
import { Slider } from "@/components/ui/slider";
import type { BrowserPlayerController } from "@/hooks/useBrowserPlayer";
import { localPlayerLabel } from "@/lib/platform";
import { cn } from "@/lib/utils";

interface DeviceListProps {
  zones: ZoneSnapshot[];
  activeZoneId: string;
  discovering: boolean;
  transcodeAvailable: boolean;
  browserPlayer: BrowserPlayerController;
  onSelectZone: (zoneId: string) => void;
  onSetZoneQuality: (zoneId: string, quality: AudioQuality) => void;
  onDiscover: () => void;
  onOpenConnect: () => void;
  /** Move playback from the active zone to the picked zone; resolves false on failure. */
  onTransferZone?: (toZoneId: string) => Promise<boolean>;
  /** True when the active zone holds Tacet-controlled playback that can be moved. */
  canTransfer?: boolean;
  onDone?: () => void;
}

interface EndpointQualityPanelProps {
  zone: ZoneSnapshot;
  transcodeAvailable: boolean;
  onChange: (quality: AudioQuality) => void;
}

function EndpointQualityPanel({ zone, transcodeAvailable, onChange }: EndpointQualityPanelProps) {
  const lossyCodec = rendererLossyCodec(zone.renderer);
  const supportsLossy = lossyCodec !== null;
  const current = zone.audioQuality ?? "original";
  const effective = !supportsLossy && current.startsWith("opus_") ? "original" : current;
  const idx = audioQualityIndex(effective);
  const stop = audioQualityStop(effective, lossyCodec ?? "opus");

  return (
    <div
      className="mx-1.5 mt-2 mb-1.5 rounded-xl border border-white/[0.08] bg-white/[0.03] px-3 py-2.5"
      onClick={(e) => e.stopPropagation()}
    >
      <div className="flex items-baseline justify-between gap-2 mb-2.5">
        <span className="text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">Audio Quality</span>
        <div className="text-right">
          <span className="text-xs font-medium text-foreground">{stop.label}</span>
          <span className="ml-1.5 text-[11px] text-muted-foreground">{stop.detail}</span>
        </div>
      </div>

      {supportsLossy ? (
        <>
          {/* Inset slider so Radix thumb centers (radius 7px) align dead-center over the 6 grid columns */}
          <div className="px-[calc(100%/12-7px)]">
            <Slider
              aria-label={`Audio quality for ${zone.renderer.name}`}
              min={0}
              max={AUDIO_QUALITY_STOPS.length - 1}
              step={1}
              alwaysShowThumb
              disabled={!transcodeAvailable}
              value={[idx]}
              onValueChange={([v]) => {
                const next = AUDIO_QUALITY_STOPS[v];
                if (next && next.value !== current) {
                  onChange(next.value);
                }
              }}
              className="my-1"
            />
          </div>

          <div className="mt-2 grid grid-cols-6 text-center">
            {AUDIO_QUALITY_STOPS.map((s) => {
              const display = audioQualityStop(s.value, lossyCodec);
              const selected = s.value === effective;
              return (
                <button
                  key={s.value}
                  type="button"
                  disabled={!transcodeAvailable && s.value !== "original"}
                  onClick={() => {
                    if (s.value !== current) onChange(s.value);
                  }}
                  className={cn(
                    "mx-0.5 rounded px-0.5 py-0.5 text-[10px] font-medium transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed",
                    selected ? "text-emerald-300 bg-emerald-500/15" : "text-muted-foreground hover:text-foreground",
                  )}
                  title={`${display.label} (${display.detail})`}
                >
                  {display.shortLabel}
                </button>
              );
            })}
          </div>
        </>
      ) : (
        <div className="grid grid-cols-2 gap-1.5">
          {(["original", "wav"] as const).map((q) => {
            const s = audioQualityStop(q);
            const selected = effective === q;
            return (
              <button
                key={q}
                type="button"
                disabled={!transcodeAvailable && q !== "original"}
                onClick={() => {
                  if (q !== current) onChange(q);
                }}
                className={cn(
                  "rounded-lg px-2.5 py-1.5 text-xs font-medium transition-colors cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed border",
                  selected
                    ? "border-emerald-500/35 bg-emerald-500/15 text-emerald-300"
                    : "border-white/[0.07] bg-white/[0.03] text-muted-foreground hover:text-foreground hover:bg-white/[0.06]",
                )}
              >
                {s.label}
              </button>
            );
          })}
        </div>
      )}

      {!transcodeAvailable ? (
        <p className="mt-2 text-[11px] leading-4 text-amber-300/80">
          Install ffmpeg with libopus on the server to enable transcoding.
        </p>
      ) : (
        <p className="mt-2 text-[11px] leading-4 text-muted-foreground">Applies on next track.</p>
      )}
    </div>
  );
}

/**
 * Spotify Connect-style output selector listing UPnP renderers and the local
 * browser player endpoint, with per-endpoint audio quality controls, network
 * scan, and manual URL actions.
 */
export function DeviceList({
  zones,
  activeZoneId,
  discovering,
  transcodeAvailable,
  browserPlayer,
  onSelectZone,
  onSetZoneQuality,
  onDiscover,
  onOpenConnect,
  onTransferZone,
  canTransfer,
  onDone,
}: DeviceListProps) {
  const [editingZoneId, setEditingZoneId] = useState<string | null>(null);
  const [transferringId, setTransferringId] = useState<string | null>(null);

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

  const ownLocalZoneIds = new Set<string>(browserPlayer.ownZoneIds ?? []);
  if (browserPlayer.zoneId) ownLocalZoneIds.add(browserPlayer.zoneId);
  if (browserPlayer.enabled && browserPlayer.expectedZoneId) ownLocalZoneIds.add(browserPlayer.expectedZoneId);
  const remoteZones = zones.filter((z) => !ownLocalZoneIds.has(z.zoneId));
  const browserZone = browserPlayer.zoneId ? zones.find((z) => z.zoneId === browserPlayer.zoneId) : undefined;
  const browserQualityStop = browserZone ? audioQualityStop(browserZone.audioQuality) : null;
  const browserNonOriginal = Boolean(browserZone?.audioQuality && browserZone.audioQuality !== "original");

  const toggleQualityEditor = (zoneId: string) => {
    setEditingZoneId((prev) => (prev === zoneId ? null : zoneId));
  };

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
              <button
                type="button"
                onClick={() => toggleQualityEditor(browserZone.zoneId)}
                className={cn(
                  "flex h-7 w-7 items-center justify-center rounded-lg transition-colors cursor-pointer",
                  editingZoneId === browserZone.zoneId
                    ? "bg-white/15 text-foreground"
                    : "text-muted-foreground hover:bg-white/10 hover:text-foreground",
                )}
                title="Audio quality"
                aria-label={`Configure audio quality for ${localPlayerLabel}`}
              >
                <SlidersHorizontal className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
        </div>

        {browserZone && editingZoneId === browserZone.zoneId && (
          <EndpointQualityPanel
            zone={browserZone}
            transcodeAvailable={transcodeAvailable}
            onChange={(q) => onSetZoneQuality(browserZone.zoneId, q)}
          />
        )}
      </div>

      {/* Discovered UPnP & remote player zones (excluding this machine's local endpoint(s)) */}
      {remoteZones.length > 0 && (
        <div className="my-1 border-t border-white/[0.06] pt-1 space-y-0.5 max-h-80 overflow-y-auto">
          {remoteZones.map((z) => {
              const active = z.zoneId === activeZoneId;
              const playing = z.state === "playing";
              const qStop = audioQualityStop(z.audioQuality);
              const nonOriginal = Boolean(z.audioQuality && z.audioQuality !== "original");
              const editing = editingZoneId === z.zoneId;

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
                        ) : z.renderer.kind === "cast" ? (
                          <Cast className="h-4 w-4" />
                        ) : (
                          <Speaker className="h-4 w-4" />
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
                      {canTransfer && !active && transferButton(z.zoneId, z.renderer.name)}
                      <button
                        type="button"
                        onClick={() => toggleQualityEditor(z.zoneId)}
                        className={cn(
                          "flex h-7 w-7 items-center justify-center rounded-lg transition-colors cursor-pointer",
                          editing
                            ? "bg-white/15 text-foreground"
                            : "text-muted-foreground hover:bg-white/10 hover:text-foreground",
                        )}
                        title="Audio quality"
                        aria-label={`Configure audio quality for ${z.renderer.name}`}
                      >
                        <SlidersHorizontal className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>

                  {editing && (
                    <EndpointQualityPanel
                      zone={z}
                      transcodeAvailable={transcodeAvailable}
                      onChange={(q) => onSetZoneQuality(z.zoneId, q)}
                    />
                  )}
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
