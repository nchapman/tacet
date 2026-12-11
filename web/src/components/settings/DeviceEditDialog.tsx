import { useEffect, useState } from "react";
import { Check, Loader2, Sparkles } from "lucide-react";
import { tacetClient } from "@/api/client";
import { AUDIO_QUALITY_STOPS, audioQualityStop, normalizeAudioQuality, rendererLossyCodec } from "@/api/format";
import { DEVICE_ICONS, type AudioQuality, type UpdateDeviceRequest, type ZoneSnapshot } from "@/api/types";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { DEVICE_ICON_COMPONENTS, deviceIconComponent, deviceKeyForZone } from "@/lib/deviceIcons";
import { cn } from "@/lib/utils";

/** Sentinel for "no icon override — derive from the device kind". */
const AUTO_ICON = "auto";

interface DeviceEditDialogProps {
  zone: ZoneSnapshot;
  /** Whether this is the device the app itself is playing on ("This device"). */
  isLocal?: boolean;
  /**
   * Whether the server can transcode (ffmpeg available). Required so every
   * host must state the real server capability — a silent default would let a
   * caller accidentally bypass the quality gating.
   */
  transcodeAvailable: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Called after a successful save so the parent can reflect changes. */
  onSaved?: () => void;
}

/**
 * Single editor for a device's management settings: name, fixed icon picker,
 * hide, private, and per-device audio quality. Persists through
 * `PATCH /api/v1/devices/{id}` keyed by the stable device identity.
 */
export function DeviceEditDialog({
  zone,
  isLocal = false,
  transcodeAvailable,
  open,
  onOpenChange,
  onSaved,
}: DeviceEditDialogProps) {
  const device = deviceKeyForZone(zone);
  // Seed from the RAW overrides, not the effective values: an empty name means "no
  // override" (fall back to the derived name), and AUTO means the icon is derived.
  // This keeps an unrelated save from pinning a derived name/icon as a permanent
  // override, which would silently defeat the precedence rule.
  const initialName = zone.nameOverride ?? "";
  const initialIcon = zone.iconOverride ?? AUTO_ICON;
  const initialPrivate = zone.private ?? false;
  const initialQuality = zone.audioQuality ?? "original";
  const [name, setName] = useState(initialName);
  const [icon, setIcon] = useState<string>(initialIcon);
  const [hidden, setHidden] = useState(false);
  const [privateFlag, setPrivateFlag] = useState(initialPrivate);
  const [quality, setQuality] = useState<AudioQuality>(initialQuality);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Quality capabilities: lossy stops only when the renderer negotiated a lossy
  // codec AND the server can transcode. Labels are codec-aware (Opus vs AAC).
  const lossyCodec = rendererLossyCodec(zone.renderer);
  const supportsLossy = lossyCodec !== null && transcodeAvailable;
  // Lossy stops require both a lossy renderer codec AND a transcoder. WAV
  // streams directly when ffmpeg exists (no libopus needed); without any
  // transcoder, only Original is guaranteed to play.
  const qualityStops = AUDIO_QUALITY_STOPS.filter(
    (s) => s.value === "original" || (s.value === "wav" && transcodeAvailable) || supportsLossy,
  );
  // Normalize any stored quality the current capabilities can't serve — a lossy
  // stop on a lossless renderer, or WAV on a server without a transcoder — to
  // "original" so the controlled select never renders a blank value. Display
  // only: `quality` stays raw, so an unrelated save never patches the stale
  // override.
  const effectiveQuality = normalizeAudioQuality(
    quality,
    qualityStops.map((s) => s.value),
  );

  // Re-seed from the zone whenever the dialog (re)opens for a different device.
  useEffect(() => {
    if (!open) return;
    setName(zone.nameOverride ?? "");
    setIcon(zone.iconOverride ?? AUTO_ICON);
    setHidden(false);
    setPrivateFlag(zone.private ?? false);
    setQuality(zone.audioQuality ?? "original");
    setError(null);
  }, [open, device, zone]);

  const save = async () => {
    // Send ONLY the fields the user actually changed: honors the partial-update
    // contract, never clobbers untouched settings, and only touches the host-only
    // hide/private flags when the toggle was really flipped.
    const trimmed = name.trim();
    const patch: UpdateDeviceRequest = {};
    if (trimmed !== initialName.trim()) patch.name = trimmed || null;
    if (icon !== initialIcon) patch.icon = icon === AUTO_ICON ? null : icon;
    if (privateFlag !== initialPrivate) patch.private = privateFlag;
    if (hidden) patch.hidden = true; // a listed zone is visible, so hiding is the only change
    if (quality !== initialQuality) patch.audioQuality = quality;

    if (Object.keys(patch).length === 0) {
      onOpenChange(false);
      return;
    }
    setSaving(true);
    setError(null);
    try {
      await tacetClient.updateDevice(device, patch);
      onSaved?.();
      onOpenChange(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to save device settings");
    } finally {
      setSaving(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-lg p-5 sm:p-6">
        <div className="space-y-1">
          <DialogTitle className="flex items-center gap-2 text-lg font-semibold text-white">
            Edit device
            {isLocal ? (
              <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-medium text-emerald-300">
                This device
              </span>
            ) : null}
          </DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {zone.renderer.model || zone.renderer.kind} · {device}
          </DialogDescription>
        </div>

        <div className="space-y-4 pt-1">
          <label className="block space-y-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-white/60">
              Name
            </span>
            <Input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={zone.renderer.name || "Override the device name"}
              maxLength={64}
            />
            {!name.trim() && zone.renderer.name ? (
              <span className="block text-[11px] text-muted-foreground">
                Using derived name: {zone.renderer.name}
              </span>
            ) : null}
          </label>

          <div className="space-y-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-white/60">
              Icon
            </span>
            <div role="radiogroup" aria-label="Icon" className="flex flex-wrap gap-2">
              <button
                type="button"
                role="radio"
                aria-checked={icon === AUTO_ICON}
                aria-label="Auto"
                title="Auto (derive from device type)"
                onClick={() => setIcon(AUTO_ICON)}
                className={cn(
                  "flex h-9 w-9 items-center justify-center rounded-lg border transition-colors cursor-pointer",
                  icon === AUTO_ICON
                    ? "border-emerald-400/40 bg-emerald-500/15 text-emerald-200"
                    : "border-white/10 bg-white/[0.03] text-muted-foreground hover:bg-white/[0.07]",
                )}
              >
                <Sparkles className="h-4 w-4" />
              </button>
              {DEVICE_ICONS.map((key) => {
                const Icon = DEVICE_ICON_COMPONENTS[key];
                const selected = icon === key;
                return (
                  <button
                    key={key}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    aria-label={key}
                    onClick={() => setIcon(key)}
                    className={cn(
                      "flex h-9 w-9 items-center justify-center rounded-lg border transition-colors cursor-pointer",
                      selected
                        ? "border-emerald-400/40 bg-emerald-500/15 text-emerald-200"
                        : "border-white/10 bg-white/[0.03] text-muted-foreground hover:bg-white/[0.07]",
                    )}
                  >
                    <Icon className="h-4 w-4" />
                  </button>
                );
              })}
            </div>
          </div>

          <div className="space-y-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-white/60">
              Audio quality
            </span>
            <Select
              value={effectiveQuality}
              onValueChange={(value) => setQuality(value as AudioQuality)}
            >
              <SelectTrigger aria-label="Audio quality" className="h-9 w-full rounded-lg">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {qualityStops.map((s) => {
                  const display = audioQualityStop(s.value, lossyCodec ?? "opus");
                  return (
                    <SelectItem key={s.value} value={s.value}>
                      {display.label} — {display.detail}
                    </SelectItem>
                  );
                })}
              </SelectContent>
            </Select>
            {/* The ffmpeg/libopus hint is only relevant when the renderer
                negotiated a lossy codec: installing ffmpeg is exactly what
                unlocks the hidden lossy stops. For a lossless-only renderer
                the claim would be misleading, so fall through to the neutral
                copy (the select above always offers a valid, applicable stop). */}
            {lossyCodec !== null && !transcodeAvailable ? (
              <span className="block text-[11px] text-amber-300/80">
                Install ffmpeg with libopus on the server to enable transcoding.
              </span>
            ) : (
              <span className="block text-[11px] text-muted-foreground">Applies on next track.</span>
            )}
            {supportsLossy && (
              <span className="block text-[11px] text-muted-foreground">
                For live radio, the lossy bitrate is a ceiling. If the station’s stream bitrate is
                unknown or already at or below the limit, Tacet relays the original stream.
              </span>
            )}
            {transcodeAvailable && (
              <span className="block text-[11px] text-muted-foreground">
                WAV conversion is not supported for live radio.
              </span>
            )}
          </div>

          <div className="flex items-center justify-between gap-3 rounded-lg border border-white/[0.08] bg-white/[0.02] px-3 py-2.5">
            <div className="min-w-0">
              <div className="text-sm font-medium text-white">Hide this device</div>
              <div className="text-xs text-muted-foreground">
                Removed from every device list; hidden zones reject control.
              </div>
            </div>
            <Switch checked={hidden} onCheckedChange={setHidden} aria-label="Hide device" />
          </div>

          <div className="flex items-center justify-between gap-3 rounded-lg border border-white/[0.08] bg-white/[0.02] px-3 py-2.5">
            <div className="min-w-0">
              <div className="text-sm font-medium text-white">Private</div>
              <div className="text-xs text-muted-foreground">
                Allow control only from this machine (reads stay open).
              </div>
            </div>
            <Switch checked={privateFlag} onCheckedChange={setPrivateFlag} aria-label="Private device" />
          </div>
        </div>

        <div className="flex justify-end gap-2 pt-2">
          {error ? (
            <span className="mr-auto self-center text-xs text-red-400" role="alert">
              {error}
            </span>
          ) : null}
          <Button type="button" variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button type="button" size="sm" onClick={save} disabled={saving}>
            {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
            Save
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export { deviceIconComponent };
