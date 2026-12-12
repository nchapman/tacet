import { Laptop, ListOrdered, Loader2, Maximize2, Pause, Play, Speaker, Users } from "lucide-react";
import { memo, useCallback, useState } from "react";
import { useSearchParams } from "react-router";
import { fmtCount, fmtDuration, fmtOutputQuality, rendererLossyCodec } from "@/api/format";
import type { Group, QobuzQuality, RadioSeedKind, RepeatMode, SavedRenderer, StreamMode, TransportAction, ZoneSnapshot } from "@/api/types";
import { DeviceList } from "@/components/player/DevicePicker";
import { computeRelativeGroupVolumes, groupAverageVolume, groupRowLabel } from "@/lib/grouping";
import { NowPlayingOverlay } from "@/components/player/NowPlayingOverlay";
import { DeviceEditDialog } from "@/components/settings/DeviceEditDialog";
import { SignalPathPopover } from "@/components/player/SignalPathPopover";
import { getZonePlaybackFlags, TransportButtons, VolumeControl } from "@/components/player/TransportControls";
import { RadioHeart } from "@/components/player/RadioHeart";
import { RadioIconButton } from "@/components/RadioButton";
import { AlbumArt } from "@/components/ui/artwork";
import { Button } from "@/components/ui/button";
import { Tip } from "@/components/ui/tooltip";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Slider } from "@/components/ui/slider";
import type { BrowserPlayerController } from "@/hooks/useBrowserPlayer";
import { usePlaybackClock } from "@/hooks/usePlaybackClock";
import { radioStreamFormat } from "@/lib/internetRadio";
import { getNowPlayingMetadata } from "@/lib/nowPlaying";
import { localPlayerLabel } from "@/lib/platform";
import { useAlbumHoverPrefetch, useArtistHoverPrefetch } from "@/lib/prefetch";
import { cn } from "@/lib/utils";

interface PlayerBarProps {
  zones: ZoneSnapshot[];
  activeZone: ZoneSnapshot | null;
  getClockOffsetMs: () => number;
  discovering: boolean;
  transcodeAvailable: boolean;
  streamMode?: StreamMode;
  qobuzMaxQuality?: QobuzQuality;
  queueOpen: boolean;
  browserPlayer: BrowserPlayerController;
  onTransport: (action: TransportAction) => void;
  onSeek: (sec: number) => void;
  onVolume: (vol: number) => void;
  onMute: (muted: boolean) => void;
  onShuffle: (enabled: boolean) => void;
  onRepeat: (mode: RepeatMode) => void;
  onSelectZone: (zoneId: string) => void;
  onDiscover: () => void;
  onOpenConnect: () => void;
  /** Move playback from the active zone to another device (Spotify-Connect style transfer). */
  onTransferZone?: (toZoneId: string) => Promise<boolean>;
  onToggleQueue: () => void;
  onJumpItem?: (itemId: string) => void;
  onOpenAlbum?: (albumId: string) => void;
  onOpenArtist?: (artist: string) => void;
  onStartRadio?: (kind: RadioSeedKind, id: string) => void;
  radioLoadingKey?: string | null;
  /** Existing Songcast groups + orchestration, rendered inside the device picker. */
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
  savedRenderers?: SavedRenderer[];
  onForgetRenderer?: (url: string) => Promise<void>;
}

export const PlayerBar = memo(function PlayerBar({
  zones,
  activeZone,
  getClockOffsetMs,
  discovering,
  transcodeAvailable,
  streamMode,
  qobuzMaxQuality,
  queueOpen,
  browserPlayer,
  onTransport,
  onSeek,
  onVolume,
  onMute,
  onShuffle,
  onRepeat,
  onSelectZone,
  onDiscover,
  onOpenConnect,
  onTransferZone,
  onToggleQueue,
  onJumpItem,
  onOpenAlbum,
  onOpenArtist,
  onStartRadio,
  radioLoadingKey,
  groups,
  onCreateGroup,
  onDeleteGroup,
  onRelinkGroup,
  onPatchGroup,
  onSetZoneVolume,
  onSetZoneMute,
  savedRenderers,
  onForgetRenderer,
}: PlayerBarProps) {
  const [scrubPos, setScrubPos] = useState<number | null>(null);
  const [volDraft, setVolDraft] = useState<number | null>(null);
  const [devicePopoverOpen, setDevicePopoverOpen] = useState(false);
  // Device edit dialog host: rendered OUTSIDE the popover/overlay so the Radix
  // modal is never nested inside another floating layer. Opened via the picker's
  // pencil buttons after the host surface has been closed.
  const [editZone, setEditZone] = useState<{ zone: ZoneSnapshot; isLocal: boolean } | null>(null);
  const openDeviceEditor = (zone: ZoneSnapshot, isLocal: boolean) => setEditZone({ zone, isLocal });
  const [searchParams, setSearchParams] = useSearchParams();
  const playerParam = searchParams.get("player");
  const expanded = playerParam === "1" || playerParam === "devices";
  const overlayPanel: "player" | "devices" = playerParam === "devices" ? "devices" : "player";

  const openOverlay = useCallback(
    (panel: "player" | "devices") => {
      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          next.set("player", panel === "devices" ? "devices" : "1");
          return next;
        },
        { replace: expanded },
      );
    },
    [expanded, setSearchParams],
  );

  const closeOverlay = useCallback(() => {
    setSearchParams((prev) => {
      if (!prev.has("player")) return prev;
      const next = new URLSearchParams(prev);
      next.delete("player");
      return next;
    });
  }, [setSearchParams]);

  const positionSec = usePlaybackClock(activeZone, getClockOffsetMs);
  const { track, playing, buffering, hasZone, hasPlayable, shuffle, repeat } = getZonePlaybackFlags(activeZone);
  const { isRadio, artist, album, subtitle } = getNowPlayingMetadata(track);
  const stationId = isRadio && track ? track.externalId || track.id.replace(/^radio:/, "") : null;
  const radioHeart = stationId && track ? <RadioHeart key={stationId} stationId={stationId} name={track.title} /> : null;

  const trackAlbumPrefetch = useAlbumHoverPrefetch(track?.albumId);
  const trackArtistPrefetch = useArtistHoverPrefetch(artist);

  const duration = Math.max(0, activeZone?.durationSec || track?.durationSec || 0);
  const shownPos = scrubPos ?? Math.min(positionSec, duration || positionSec);
  const activeGroup = activeZone ? groups.find((g) => g.leaderZoneId === activeZone.zoneId) : undefined;
  const baseVol = activeGroup ? groupAverageVolume(activeGroup, zones) : (activeZone?.volume ?? 0);
  const shownVol = volDraft ?? baseVol;
  const handleVolume = useCallback(
    (vol: number) => {
      if (activeGroup) {
        const updates = computeRelativeGroupVolumes(activeGroup, zones, vol);
        void Promise.all(updates.map(({ zoneId, volume }) => onSetZoneVolume(zoneId, volume)));
        return;
      }
      onVolume(vol);
    },
    [activeGroup, zones, onSetZoneVolume, onVolume],
  );
  const handleMute = useCallback(
    (muted: boolean) => {
      if (activeGroup && onSetZoneMute) {
        void Promise.all(activeGroup.members.map((m) => onSetZoneMute(m.zoneId, muted)));
        return;
      }
      onMute(muted);
    },
    [activeGroup, onSetZoneMute, onMute],
  );
  const groupMuted = activeGroup
    ? activeGroup.members.every((m) => zones.find((z) => z.zoneId === m.zoneId)?.muted)
    : Boolean(activeZone?.muted);
  const isBrowserActive = Boolean(browserPlayer.enabled && activeZone?.zoneId === browserPlayer.zoneId);
  const canTransfer = Boolean(activeZone?.currentItemId);
  const localPending =
    browserPlayer.enabled &&
    (browserPlayer.status === "connecting" ||
      browserPlayer.status === "reconnecting" ||
      Boolean(browserPlayer.zoneId && !zones.some((z) => z.zoneId === browserPlayer.zoneId)));
  const activeDeviceName = activeGroup
    ? groupRowLabel(activeGroup, zones)
    : activeZone
      ? isBrowserActive
        ? localPlayerLabel
        : activeZone.renderer.name
    : localPending
      ? "Connecting…"
      : "No Device";
  const activeQuality = activeZone?.activeQuality;
  const qualLabel = track
    ? isRadio && !activeQuality?.startsWith("opus_")
      ? radioStreamFormat(track)
      : fmtOutputQuality(track, activeQuality, rendererLossyCodec(activeZone?.renderer) ?? "opus")
    : "";
  const trackProvider = track ? track.provider || track.source : "";
  const progressPct = duration > 0 ? Math.min(100, (shownPos / duration) * 100) : 0;

  return (
    <>
      {/* ==================== DESKTOP PLAYER BAR (>= lg) ==================== */}
      <footer
        aria-label="Player controls"
        className="hidden lg:grid grid-cols-[minmax(220px,1fr)_minmax(340px,540px)_minmax(240px,1fr)] items-center gap-4 h-[84px] shrink-0 border-t border-white/[0.08] bg-black/25 px-4 relative overflow-hidden select-none"
      >
        {/* Left: Track artwork, metadata & format badge */}
        <div className="relative z-10 flex min-w-0 items-center gap-3">
          <button
            type="button"
            {...trackAlbumPrefetch}
            disabled={!track?.albumId}
            onClick={() => track?.albumId && onOpenAlbum?.(track.albumId)}
            aria-label={album ? `Open album ${album}` : "Open album"}
            className="relative h-13 w-13 shrink-0 rounded-lg overflow-hidden shadow-lg ring-1 ring-white/10 cursor-pointer disabled:cursor-default"
            title={album ? `Go to ${album}` : undefined}
          >
            <AlbumArt artworkUrl={track?.artworkUrl} alt={album || track?.title || "No track"} priority className="h-full w-full" />
          </button>
          <div className="min-w-0 flex-1">
            {track ? (
              <>
                <div className="flex items-center gap-2 min-w-0">
                  <button
                    type="button"
                    {...trackAlbumPrefetch}
                    onClick={() => track.albumId && onOpenAlbum?.(track.albumId)}
                    className="truncate text-[13.5px] font-medium text-foreground hover:underline cursor-pointer text-left"
                  >
                    {track.title}
                  </button>
                </div>
                <div className="flex items-center gap-1.5 mt-0.5 min-w-0">
                  {isRadio && !artist ? (
                    <span className="truncate text-xs text-muted-foreground">{subtitle}</span>
                  ) : (
                    <button
                      type="button"
                      {...trackArtistPrefetch}
                      onClick={() => artist && onOpenArtist?.(artist)}
                      className="truncate text-xs text-muted-foreground hover:text-foreground hover:underline cursor-pointer text-left"
                    >
                      {artist}
                    </button>
                  )}
                  {(trackProvider || qualLabel) && (
                    <SignalPathPopover
                      track={track}
                      zone={activeZone}
                      qualLabel={qualLabel}
                      isBrowserActive={isBrowserActive}
                      localOutput={browserPlayer.outputInfo}
                      streamMode={streamMode}
                      qobuzMaxQuality={qobuzMaxQuality}
                      variant="led"
                    />
                  )}
                </div>
              </>
            ) : (
              <div>
                <div className="text-[13px] font-medium text-muted-foreground">Not Playing</div>
                <div className="text-xs text-muted-foreground/60">Choose an album to listen</div>
              </div>
            )}
          </div>
        </div>

        {/* Center: Transport + Scrub Bar */}
        <div className="relative z-10 flex flex-col items-center gap-1.5">
          <TransportButtons
            shuffle={shuffle}
            repeat={repeat}
            playing={playing}
            buffering={buffering}
            hasZone={hasZone}
            hasPlayable={hasPlayable}
            size="sm"
            onTransport={onTransport}
            onShuffle={onShuffle}
            onRepeat={onRepeat}
          />

          <div className="flex w-full items-center gap-2.5">
            <span className="w-10 text-right text-[11px] font-mono tabular-nums text-muted-foreground">
              {fmtDuration(shownPos)}
            </span>
            <Slider
              aria-label="Seek position"
              min={0}
              max={duration || 1}
              step={1}
              value={[Math.min(shownPos, duration || 1)]}
              disabled={!hasZone || duration === 0}
              onValueChange={([v]) => setScrubPos(v)}
              onValueCommit={([v]) => {
                onSeek(v);
                setScrubPos(null);
              }}
              className="flex-1"
            />
            <span className="w-10 text-[11px] font-mono tabular-nums text-muted-foreground">
              {fmtDuration(duration)}
            </span>
          </div>
        </div>

        {/* Right: Output Device Popover, Radio, Queue Toggle, Volume, Expand */}
        <div className="relative z-10 flex items-center justify-end gap-1.5">
          <Popover open={devicePopoverOpen} onOpenChange={setDevicePopoverOpen}>
            <Tip label="Select playback device">
              <PopoverTrigger asChild>
                <button
                  type="button"
                  aria-label="Select playback device"
                  className={cn(
                    "inline-flex h-8 max-w-[175px] items-center gap-2 rounded-full border px-2.5 text-xs font-medium transition-colors cursor-pointer",
                    hasZone
                      ? "border-white/[0.08] bg-white/[0.04] text-foreground/85 hover:bg-white/[0.08] hover:text-white"
                      : "border-white/[0.06] bg-white/[0.03] text-muted-foreground hover:text-foreground",
                  )}
                >
                {isBrowserActive ? (
                  <Laptop className={cn("h-3.5 w-3.5 shrink-0", playing ? "text-emerald-400" : "text-muted-foreground")} />
                ) : activeGroup ? (
                  <Users className={cn("h-3.5 w-3.5 shrink-0", playing ? "text-emerald-400" : "text-muted-foreground")} />
                ) : (
                  <Speaker className={cn("h-3.5 w-3.5 shrink-0", playing ? "text-emerald-400" : "text-muted-foreground")} />
                )}
                  <span className="truncate">{activeDeviceName}</span>
                </button>
              </PopoverTrigger>
            </Tip>
            <PopoverContent align="end" side="top" className="max-h-[calc(100dvh-110px)] overflow-y-auto">
              <DeviceList
                zones={zones}
                activeZoneId={activeZone?.zoneId ?? ""}
                discovering={discovering}
                browserPlayer={browserPlayer}
                onSelectZone={onSelectZone}
                onDiscover={onDiscover}
                onOpenConnect={onOpenConnect}
                onTransferZone={onTransferZone}
                canTransfer={canTransfer}
                onDone={() => setDevicePopoverOpen(false)}
                onEditZone={openDeviceEditor}
                groups={groups}
                onCreateGroup={onCreateGroup}
                onDeleteGroup={onDeleteGroup}
                onRelinkGroup={onRelinkGroup}
                onPatchGroup={onPatchGroup}
                onSetZoneVolume={onSetZoneVolume}
                onSetZoneMute={onSetZoneMute}
                savedRenderers={savedRenderers}
                onForgetRenderer={onForgetRenderer}
              />
            </PopoverContent>
          </Popover>

          {isRadio ? radioHeart : track?.id && (
            <RadioIconButton
              kind="track"
              seedId={track.id}
              label={`Start Song Radio from ${track.title}`}
              onStartRadio={onStartRadio}
              radioLoadingKey={radioLoadingKey}
              variant="toolbar"
            />
          )}

          <Tip label="Toggle queue">
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              onClick={onToggleQueue}
              aria-label="Toggle queue"
              aria-pressed={queueOpen}
              className={cn("relative", queueOpen && "text-emerald-400 bg-emerald-400/10")}
            >
              <ListOrdered className="h-4 w-4" />
              {(activeZone?.queue?.length ?? 0) > 0 && (
                <span className="absolute -top-1 -right-1.5 flex h-4 min-w-4 items-center justify-center rounded-full border border-white/15 bg-black/75 backdrop-blur-md px-1 text-[9px] font-mono text-foreground shadow">
                  {fmtCount(activeZone!.queue.length)}
                </span>
              )}
            </Button>
          </Tip>

          <div className="flex items-center gap-1.5 pl-1">
            <VolumeControl
              shownVol={shownVol}
              muted={groupMuted}
              hasZone={hasZone}
              onVolDraft={setVolDraft}
              onVolume={handleVolume}
              onMute={handleMute}
            />
          </div>

          <Tip label="Full screen player">
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              disabled={!track}
              onClick={() => openOverlay("player")}
              aria-label="Open full screen player"
              className="text-muted-foreground hover:text-foreground"
            >
              <Maximize2 className="h-3.5 w-3.5" />
            </Button>
          </Tip>
        </div>
      </footer>

      {/* ==================== MOBILE MINI-PLAYER (< lg) ==================== */}
      <div className="lg:hidden shrink-0 px-2 pb-1.5 bg-transparent">
        <div className="relative overflow-hidden rounded-2xl border border-white/[0.1] bg-[#141419]/65 backdrop-blur-2xl backdrop-saturate-150 shadow-xl">
          <div className="h-[2px] w-full bg-white/[0.08]">
            <div className="h-full bg-emerald-400 transition-[width] duration-300" style={{ width: `${progressPct}%` }} />
          </div>

          <div className="flex items-center gap-3 px-2.5 py-2">
            <button
              type="button"
              onClick={() => openOverlay("player")}
              className="flex min-w-0 flex-1 items-center gap-3 text-left cursor-pointer"
            >
              <AlbumArt
                artworkUrl={track?.artworkUrl}
                alt={track?.title || "Now Playing"}
                priority
                className="h-11 w-11 shrink-0 rounded-lg ring-1 ring-white/10"
              />
              <div className="min-w-0 flex-1">
                <div className="truncate text-[13.5px] font-medium text-foreground">
                  {track ? track.title : "Not Playing"}
                </div>
                <div className="flex items-center gap-1.5 text-xs text-muted-foreground truncate">
                  <span className="truncate">{track ? subtitle : activeDeviceName}</span>
                  {track && (
                    <span className="inline-flex items-center gap-1 text-[11px] text-emerald-400 shrink-0">
                      · {activeDeviceName}
                    </span>
                  )}
                </div>
              </div>
            </button>

            {radioHeart}
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              onClick={() => openOverlay("devices")}
              aria-label="Output device"
              className={cn(hasZone && "text-emerald-400")}
            >
              {isBrowserActive ? <Laptop className="h-4 w-4" /> : <Speaker className="h-4 w-4" />}
            </Button>

            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              disabled={!hasPlayable}
              onClick={() => onTransport(playing || buffering ? "pause" : "play")}
              aria-label={buffering ? "Buffering — click to pause" : playing ? "Pause" : "Play"}
              className="text-foreground"
            >
              {buffering ? (
                <Loader2 className="h-5 w-5 animate-spin" />
              ) : playing ? (
                <Pause className="h-5 w-5 fill-current" />
              ) : (
                <Play className="h-5 w-5 fill-current" />
              )}
            </Button>
          </div>
        </div>
      </div>

      {/* ==================== UNIFIED RESPONSIVE FULL-SCREEN PLAYER ==================== */}
      <NowPlayingOverlay
        radioHeart={radioHeart}
        open={expanded}
        panel={overlayPanel}
        onPanelChange={openOverlay}
        onClose={closeOverlay}
        zones={zones}
        activeZone={activeZone}
        activeDeviceName={activeDeviceName}
        isBrowserActive={isBrowserActive}
        discovering={discovering}
        browserPlayer={browserPlayer}
        streamMode={streamMode}
        qobuzMaxQuality={qobuzMaxQuality}
        qualLabel={qualLabel}
        shownPos={shownPos}
        duration={duration}
        shownVol={shownVol}
        onScrub={setScrubPos}
        onSeek={onSeek}
        onVolDraft={setVolDraft}
        onVolume={handleVolume}
        onMute={handleMute}
        onTransport={onTransport}
        onShuffle={onShuffle}
        onRepeat={onRepeat}
        onSelectZone={onSelectZone}
        onDiscover={onDiscover}
        onOpenConnect={onOpenConnect}
        onTransferZone={onTransferZone}
        onToggleQueue={onToggleQueue}
        onJumpItem={onJumpItem}
        onOpenAlbum={onOpenAlbum}
        onOpenArtist={onOpenArtist}
        groups={groups}
        onCreateGroup={onCreateGroup}
        onDeleteGroup={onDeleteGroup}
        onRelinkGroup={onRelinkGroup}
        onPatchGroup={onPatchGroup}
        onSetZoneVolume={onSetZoneVolume}
        onSetZoneMute={onSetZoneMute}
        savedRenderers={savedRenderers}
        onForgetRenderer={onForgetRenderer}
        onEditZone={(zone, isLocal) => {
          // Close the full-screen surface first, then open the dialog (same
          // close-then-act pattern as onOpenConnect).
          closeOverlay();
          openDeviceEditor(zone, isLocal);
        }}
      />

      {editZone ? (
        <DeviceEditDialog
          zone={editZone.zone}
          isLocal={editZone.isLocal}
          open
          onOpenChange={(o) => {
            if (!o) setEditZone(null);
          }}
          transcodeAvailable={transcodeAvailable}
        />
      ) : null}
    </>
  );
});
