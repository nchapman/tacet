// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { loadNativeAudioConfig, loadOrCreateNativeAudioUuid, saveNativeAudioConfig } from "./nativeAudio";

beforeEach(() => {
  window.localStorage.clear();
});

describe("nativeAudio config persistence", () => {
  it("defaults to System Default device with exclusive off", () => {
    expect(loadNativeAudioConfig()).toEqual({
      device: "",
      exclusive: false,
      songcastSender: false,
    });
  });

  it("persists device and exclusive mode and clears exclusive when returning to default", () => {
    saveNativeAudioConfig({
      device: "coreaudio/BuiltInSpeakerDevice",
      exclusive: true,
      songcastSender: false,
    });
    expect(loadNativeAudioConfig()).toEqual({
      device: "coreaudio/BuiltInSpeakerDevice",
      exclusive: true,
      songcastSender: false,
    });

    // Clearing the device disables exclusive mode automatically.
    saveNativeAudioConfig({ device: "", exclusive: true, songcastSender: false });
    expect(loadNativeAudioConfig()).toEqual({
      device: "",
      exclusive: false,
      songcastSender: false,
    });
  });

  it("generates and reuses a stable renderer UUID", () => {
    const first = loadOrCreateNativeAudioUuid();
    expect(first).toMatch(/^[0-9a-f-]{36}$/i);
    expect(loadOrCreateNativeAudioUuid()).toBe(first);
  });
});
