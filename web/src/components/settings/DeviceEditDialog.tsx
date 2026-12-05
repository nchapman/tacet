import { useEffect, useState } from "react";
import { Check, Loader2 } from "lucide-react";
import { tacetClient } from "@/api/client";
import { AUDIO_QUALITY_STOPS } from "@/api/format";
import { DEVICE_ICONS, type ZoneSnapshot } from "@/api/types";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { DEVICE_ICON_COMPONENTS, deviceIconComponent, deviceKeyForZone } from "@/lib/deviceIcons";
import { cn } from "@/lib/utils";

interface DeviceEditDialogProps {
  zone: ZoneSnapshot;
  /** Whether this is the device the app itself is playing on ("This device"). */
  isLocal?: boolean;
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
  open,
  onOpenChange,
  onSaved,
}: DeviceEditDialogProps) {
  const device = deviceKeyForZone(zone);
  const [name, setName] = useState(zone.renderer.name ?? "");
  const [icon, setIcon] = useState<string>(zone.icon ?? "speaker");
  const [hidden, setHidden] = useState(false);
  const [privateFlag, setPrivateFlag] = useState(zone.private ?? false);
  const [quality, setQuality] = useState<string>(zone.audioQuality ?? "original");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Re-seed from the zone whenever the dialog (re)opens for a different device.
  useEffect(() => {
    if (!open) return;
    setName(zone.renderer.name ?? "");
    setIcon(zone.icon ?? "speaker");
    setHidden(false);
    setPrivateFlag(zone.private ?? false);
    setQuality(zone.audioQuality ?? "original");
    setError(null);
  }, [open, device, zone]);

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      await tacetClient.updateDevice(device, {
        name: name.trim() || null,
        icon,
        hidden,
        private: privateFlag,
        audioQuality: quality,
      });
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
              placeholder="Override the device name"
              maxLength={80}
            />
          </label>

          <div className="space-y-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-white/60">
              Icon
            </span>
            <div role="radiogroup" aria-label="Icon" className="flex flex-wrap gap-2">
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

          <label className="block space-y-1.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-white/60">
              Audio quality
            </span>
            <select
              value={quality}
              onChange={(e) => setQuality(e.target.value)}
              className="h-9 w-full rounded-lg border border-white/10 bg-white/[0.04] px-2 text-sm text-white"
            >
              {AUDIO_QUALITY_STOPS.map((s) => (
                <option key={s.value} value={s.value} className="bg-zinc-900">
                  {s.label} — {s.detail}
                </option>
              ))}
            </select>
          </label>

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
