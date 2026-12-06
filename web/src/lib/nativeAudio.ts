import { invoke } from "@tauri-apps/api/core";
import { desktop } from "./platform";

export interface NativeAudioDevice {
  id: string;
  description: string;
  supportsExclusive: boolean;
}

export interface NativeAudioConfig {
  device: string;
  exclusive: boolean;
  /** Opt-in Songcast sender so this computer can lead a multi-room group. */
  songcastSender: boolean;
}

export interface EndpointStartRequest {
  serverUrl: string;
  device: string;
  exclusive: boolean;
  name: string;
  uuid: string;
  songcastSender: boolean;
}

export interface EndpointStartResult {
  descriptionUrl: string;
  localIp: string;
  controllerIp: string;
  /** Songcast sender URI when the sender is enabled; null otherwise. */
  songcastUrl: string | null;
}

const DEVICE_KEY = "tacet.nativeAudioDevice";
const EXCLUSIVE_KEY = "tacet.nativeAudioExclusive";
const SONGCAST_SENDER_KEY = "tacet.nativeAudioSongcastSender";
const UUID_KEY = "tacet.nativeAudioUuid";
const KNOWN_ZONE_IDS_KEY = "tacet.nativeAudioZoneIds";
const MAX_KNOWN_ZONE_IDS = 8;

export function loadNativeAudioConfig(): NativeAudioConfig {
  try {
    const device = window.localStorage.getItem(DEVICE_KEY) ?? "";
    const exclusive = Boolean(device) && window.localStorage.getItem(EXCLUSIVE_KEY) === "1";
    const songcastSender = window.localStorage.getItem(SONGCAST_SENDER_KEY) === "1";
    return { device, exclusive, songcastSender };
  } catch {
    return { device: "", exclusive: false, songcastSender: false };
  }
}

export function saveNativeAudioConfig(config: NativeAudioConfig): void {
  try {
    if (config.device) window.localStorage.setItem(DEVICE_KEY, config.device);
    else window.localStorage.removeItem(DEVICE_KEY);
    window.localStorage.setItem(EXCLUSIVE_KEY, config.device && config.exclusive ? "1" : "0");
    window.localStorage.setItem(SONGCAST_SENDER_KEY, config.songcastSender ? "1" : "0");
  } catch {
    // Ignore storage errors; config still applies for this session.
  }
}

function generateUuid(): string {
  try {
    if (typeof window.crypto?.randomUUID === "function") {
      return window.crypto.randomUUID();
    }
    const bytes = new Uint8Array(16);
    window.crypto.getRandomValues(bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
  } catch {
    return "00000000-0000-4000-8000-" + Math.random().toString(16).slice(2, 14).padEnd(12, "0");
  }
}

export function loadOrCreateNativeAudioUuid(): string {
  try {
    const saved = window.localStorage.getItem(UUID_KEY);
    if (saved && saved.trim().length > 0) return saved.trim();
    const id = generateUuid();
    window.localStorage.setItem(UUID_KEY, id);
    return id;
  } catch {
    return generateUuid();
  }
}

export function loadKnownNativeZoneIds(): string[] {
  try {
    const raw = window.localStorage.getItem(KNOWN_ZONE_IDS_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((v): v is string => typeof v === "string" && v.trim().length > 0);
  } catch {
    return [];
  }
}

export function rememberNativeZoneIds(ids: readonly string[]): string[] {
  const merged = new Set(loadKnownNativeZoneIds());
  for (const id of ids) {
    const trimmed = id.trim();
    if (trimmed) merged.add(trimmed);
  }
  const list = Array.from(merged).slice(-MAX_KNOWN_ZONE_IDS);
  try {
    window.localStorage.setItem(KNOWN_ZONE_IDS_KEY, JSON.stringify(list));
  } catch {
    // Ignore storage errors.
  }
  return list;
}

export async function listNativeAudioDevices(): Promise<NativeAudioDevice[]> {
  if (!desktop) return [];
  return invoke<NativeAudioDevice[]>("endpoint_list_devices");
}

let nativeLifecycleQueue: Promise<void> = Promise.resolve();

function enqueueNativeLifecycle<T>(fn: () => Promise<T>): Promise<T> {
  const next = nativeLifecycleQueue.then(fn, fn);
  nativeLifecycleQueue = next.then(
    () => undefined,
    () => undefined,
  );
  return next;
}

export async function startNativeAudio(req: EndpointStartRequest): Promise<EndpointStartResult> {
  if (!desktop) {
    throw new Error("Native audio is only available in Tacet Desktop.");
  }
  return enqueueNativeLifecycle(() => invoke<EndpointStartResult>("endpoint_start", { req }));
}

export async function stopNativeAudio(): Promise<void> {
  if (!desktop) return;
  await enqueueNativeLifecycle(async () => {
    await invoke("endpoint_stop");
  });
}
