import {
  Cast,
  Home,
  Laptop,
  Monitor,
  Smartphone,
  Speaker,
  Tv,
  Users,
  Wifi,
  type LucideIcon,
} from "lucide-react";
import type { DeviceIcon, ZoneSnapshot } from "@/api/types";

/**
 * Fixed picker of device icons. Keys match the server's `DEVICE_ICONS` set and the
 * `icon` field on a zone snapshot / device settings, so the picker, the server
 * default, and every list rendering agree on one glyph.
 */
export const DEVICE_ICON_COMPONENTS: Record<DeviceIcon, LucideIcon> = {
  speaker: Speaker,
  tv: Tv,
  desktop: Monitor,
  laptop: Laptop,
  phone: Smartphone,
  cast: Cast,
  home: Home,
  wifi: Wifi,
  group: Users,
};

const FALLBACK_ICON: LucideIcon = Speaker;

/** Resolve the icon component for a device icon key, tolerating unknown values. */
export function deviceIconComponent(key?: string | null): LucideIcon {
  if (key && key in DEVICE_ICON_COMPONENTS) {
    return DEVICE_ICON_COMPONENTS[key as DeviceIcon];
  }
  return FALLBACK_ICON;
}

/** The stable device-settings id for a zone (falls back to the zone id). */
export function deviceKeyForZone(zone: ZoneSnapshot): string {
  return zone.deviceIdentity ?? zone.zoneId;
}
