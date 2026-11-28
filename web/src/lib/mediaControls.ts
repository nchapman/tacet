import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { desktop } from "./platform";

export type MediaPlaybackStatus = "playing" | "paused" | "stopped";

export interface MediaStateUpdate {
  status: MediaPlaybackStatus;
  title?: string;
  artist?: string;
  album?: string;
  coverUrl?: string;
  durationSec?: number;
  positionSec?: number;
  shuffle?: boolean;
  volume?: number;
}

export type MediaControlCommand =
  | { action: "play" }
  | { action: "pause" }
  | { action: "toggle" }
  | { action: "next" }
  | { action: "prev" }
  | { action: "stop" }
  | { action: "seek"; positionSec: number }
  | { action: "seekBy"; deltaSec: number }
  | { action: "setVolume"; volume: number }
  | { action: "setShuffle"; enabled: boolean };

export async function updateDesktopMediaState(state: MediaStateUpdate): Promise<void> {
  if (!desktop) return;
  await invoke("media_update_state", { state });
}

export async function subscribeDesktopMediaControls(
  handler: (cmd: MediaControlCommand) => void,
): Promise<() => void> {
  if (!desktop) return () => {};
  const unlisten = await listen<MediaControlCommand>("media-control", (event) => {
    handler(event.payload);
  });
  return unlisten;
}
