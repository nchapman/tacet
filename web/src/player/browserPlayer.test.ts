import { afterEach, describe, expect, it, vi } from "vitest";
import type { PlayerCommand, PlayerMediaPayload, PlayerStateReport } from "../api/types";
import {
  BrowserAudioEngine,
  defaultBrowserPlayerName,
  detectBrowserCodecs,
  type AudioLike,
} from "./browserPlayer";

class FakeAudio implements AudioLike {
  src = "";
  preload = "";
  volume = 1;
  muted = false;
  currentTime = 0;
  duration = 180;
  paused = true;
  ended = false;
  playRejectWith: Error | null = null;
  playRejectOnce: Error | null = null;
  playCalls = 0;
  loadCalls = 0;
  private listeners = new Map<string, Set<EventListenerOrEventListenerObject>>();

  async play(): Promise<void> {
    this.playCalls++;
    const once = this.playRejectOnce;
    if (once) {
      this.playRejectOnce = null;
      throw once;
    }
    if (this.playRejectWith) {
      throw this.playRejectWith;
    }
    this.paused = false;
    this.ended = false;
  }

  pause(): void {
    this.paused = true;
  }

  removeAttribute(name: string): void {
    if (name === "src") this.src = "";
  }

  load(): void {
    this.loadCalls++;
    this.ended = false;
  }

  canPlayType(mime: string): CanPlayTypeResult {
    return mime === "audio/flac" || mime === "audio/mpeg" ? "probably" : "";
  }

  addEventListener(type: string, listener: EventListenerOrEventListenerObject): void {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(listener);
  }

  removeEventListener(type: string, listener: EventListenerOrEventListenerObject): void {
    this.listeners.get(type)?.delete(listener);
  }

  emit(type: string): void {
    if (type === "ended") {
      this.paused = true;
      this.ended = true;
    }
    for (const l of this.listeners.get(type) ?? []) {
      if (typeof l === "function") l({ type } as Event);
      else l.handleEvent({ type } as Event);
    }
  }
}

function makeMedia(id: string, overrides: Partial<PlayerMediaPayload> = {}): PlayerMediaPayload {
  return {
    id,
    url: `/media/local/${id}.flac`,
    title: `Title ${id}`,
    artist: "Artist",
    album: "Album",
    mime: "audio/flac",
    durationSec: 180,
    ...overrides,
  };
}

function makeEngine(onAutoplayBlocked?: (blocked: boolean) => void) {
  const audios: FakeAudio[] = [];
  const reports: PlayerStateReport[] = [];
  const engine = new BrowserAudioEngine({
    audioFactory: () => {
      const a = new FakeAudio();
      audios.push(a);
      return a;
    },
    onReportState: (rep) => reports.push(rep),
    onAutoplayBlocked,
  });
  return { engine, audios, reports };
}

const flush = () => new Promise<void>((r) => setTimeout(r, 0));

function notAllowedError(): Error {
  const err = new Error("user gesture required");
  err.name = "NotAllowedError";
  return err;
}

/** Installs a minimal navigator.mediaSession + MediaMetadata shim (node has neither). */
function stubMediaSession(setActionHandler?: (action: string) => void) {
  const handlers = new Map<string, ((details: { seekTime?: number }) => void) | null>();
  const ms = {
    metadata: null as unknown,
    playbackState: "none" as string,
    setActionHandler: vi.fn((action: string, handler: ((details: { seekTime?: number }) => void) | null) => {
      if (setActionHandler) setActionHandler(action);
      handlers.set(action, handler);
    }),
  };
  vi.stubGlobal("navigator", { userAgent: "TestAgent", mediaSession: ms });
  vi.stubGlobal(
    "MediaMetadata",
    class {
      constructor(public init: unknown) {}
    },
  );
  return { ms, handlers };
}

describe("BrowserAudioEngine", () => {
  it("detects supported browser codecs while excluding unsupported ones", () => {
    const codecs = detectBrowserCodecs(new FakeAudio());
    expect(codecs).toEqual(["audio/flac", "audio/mpeg"]);
  });

  it("handles set_uri, play, volume, mute, seek, and gapless set_next_uri swap", async () => {
    const audios: FakeAudio[] = [];
    const reports: PlayerStateReport[] = [];
    const engine = new BrowserAudioEngine({
      audioFactory: () => {
        const a = new FakeAudio();
        audios.push(a);
        return a;
      },
      onReportState: (rep) => reports.push(rep),
    });

    await engine.handleCommand({
      id: "cmd_1",
      type: "set_uri",
      media: {
        id: "local:t1",
        url: "/media/local/local:t1.flac",
        title: "Track 1",
        artist: "Artist",
        album: "Album",
        mime: "audio/flac",
        durationSec: 180,
      },
    });
    expect(audios[0].src).toBe("/media/local/local:t1.flac");
    expect(reports.at(-1)).toMatchObject({ cmdId: "cmd_1", ok: true, state: "buffering" });

    await engine.handleCommand({ id: "cmd_2", type: "play" });
    expect(audios[0].paused).toBe(false);
    expect(reports.at(-1)).toMatchObject({ cmdId: "cmd_2", ok: true, state: "playing" });

    await engine.handleCommand({ id: "cmd_3", type: "set_volume", volume: 65 });
    expect(audios[0].volume).toBeCloseTo(0.65);
    expect(audios[1].volume).toBeCloseTo(0.65);

    await engine.handleCommand({ id: "cmd_4", type: "set_mute", muted: true });
    expect(audios[0].muted).toBe(true);
    expect(audios[1].muted).toBe(true);

    await engine.handleCommand({ id: "cmd_5", type: "seek", positionSec: 42 });
    expect(audios[0].currentTime).toBe(42);

    // Preload next track into standby audio element.
    await engine.handleCommand({
      id: "cmd_6",
      type: "set_next_uri",
      media: {
        id: "local:t2",
        url: "/media/local/local:t2.flac",
        title: "Track 2",
        artist: "Artist",
        album: "Album",
        mime: "audio/flac",
        durationSec: 200,
      },
    });
    // Standby defers opening Track 2 until <=20s remaining (Track 1 is at 42s of 180s).
    expect(audios[1].src).toBe("");

    // When Track 1 ends, standby (Track 2) promotes immediately and reports PLAYING with new URI.
    audios[0].emit("ended");
    await new Promise((r) => setTimeout(r, 0));
    expect(audios[1].src).toBe("/media/local/local:t2.flac");
    expect(audios[1].paused).toBe(false);
    expect(reports.at(-1)).toMatchObject({
      state: "playing",
      trackUri: "/media/local/local:t2.flac",
    });

    // Transcoded streams trust server durationSec over bogus 0xFFFFFFFF WAV durations.
    await engine.handleCommand({
      id: "cmd_7",
      type: "set_uri",
      media: {
        id: "local:t3",
        url: "/media/local/local:t3.wav?q=wav",
        title: "Track 3",
        artist: "Artist",
        album: "Album",
        mime: "audio/wav",
        durationSec: 215,
        seekable: false,
        transcoded: true,
      },
    });
    audios[1].duration = 24347.9;
    audios[1].emit("playing");
    expect(reports.at(-1)?.durationSec).toBe(215);

    engine.dispose();
  });

  it("reports AUTOPLAY_BLOCKED and triggers onAutoplayBlocked when browser rejects play()", async () => {
    const audios: FakeAudio[] = [];
    const reports: PlayerStateReport[] = [];
    const onAutoplayBlocked = vi.fn();

    const engine = new BrowserAudioEngine({
      audioFactory: () => {
        const a = new FakeAudio();
        audios.push(a);
        return a;
      },
      onReportState: (rep) => reports.push(rep),
      onAutoplayBlocked,
    });

    const err = new Error("user gesture required");
    err.name = "NotAllowedError";
    audios[0].playRejectWith = err;

    await engine.handleCommand({
      id: "cmd_1",
      type: "set_uri",
      media: {
        id: "local:t1",
        url: "/media/local/local:t1.flac",
        title: "Track 1",
        artist: "Artist",
        album: "Album",
        mime: "audio/flac",
        durationSec: 180,
      },
    });
    await engine.handleCommand({ id: "cmd_2", type: "play" });

    expect(onAutoplayBlocked).toHaveBeenCalledWith(true);
    expect(reports.at(-1)).toMatchObject({
      cmdId: "cmd_2",
      ok: false,
      errorCode: "PLAYBACK_BLOCKED",
    });

    // Clicking Unlock Audio clears the error and starts playback.
    audios[0].playRejectWith = null;
    await engine.resumeFromGesture();
    expect(onAutoplayBlocked).toHaveBeenCalledWith(false);
    expect(audios[0].paused).toBe(false);

    engine.dispose();
  });
});

describe("detectBrowserCodecs", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it.each([
    ["application/vnd.apple.mpegurl", "probably"],
    ["application/x-mpegurl", "maybe"],
  ] as const)("reports canonical HLS support when %s probes as %s", (mime, support) => {
    const canPlayType = vi.fn((candidate: string) => candidate === mime ? support : "");
    expect(detectBrowserCodecs({ canPlayType })).toEqual(["application/vnd.apple.mpegurl"]);
    if (mime === "application/vnd.apple.mpegurl") {
      expect(canPlayType).not.toHaveBeenCalledWith("application/x-mpegurl");
    }
  });

  it("does not infer HLS support from other playable audio types", () => {
    const probe = { canPlayType: (mime: string): CanPlayTypeResult => mime === "audio/aac" ? "probably" : "" };
    expect(detectBrowserCodecs(probe)).toEqual(["audio/aac"]);
  });

  it("returns a conservative default list when no Audio probe exists", () => {
    // Node has no global Audio constructor.
    expect(detectBrowserCodecs()).toEqual(["audio/flac", "audio/mpeg", "audio/mp4", "audio/wav", "audio/ogg"]);
  });

  it("falls back to a safe codec list when the probe supports nothing", () => {
    const probe = { canPlayType: () => "" as CanPlayTypeResult };
    expect(detectBrowserCodecs(probe)).toEqual(["audio/flac", "audio/mpeg", "audio/mp4", "audio/wav"]);
  });
});

describe("defaultBrowserPlayerName", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it.each([
    ["Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Chrome/120.0 Safari/537.36", "Mac Chrome"],
    ["Mozilla/5.0 (Windows NT 10.0; Win64; x64) Edg/120.0", "Windows Edge"],
    ["Mozilla/5.0 (X11; Linux x86_64; rv:121.0) Gecko/20100101 Firefox/121.0", "Linux Firefox"],
    ["Mozilla/5.0 (iPhone; CPU iPhone OS 17_0) CriOS/120.0 Mobile/15E148 Safari/604.1", "iPhone Chrome"],
    ["Mozilla/5.0 (iPad; CPU OS 17_0) Version/17.0 Safari/605.1.15", "iPad Safari"],
    ["Mozilla/5.0 (Linux; Android 14) Chrome/120.0 Mobile Safari/537.36", "Android Chrome"],
    ["SomeUnknownAgent/1.0", "Browser"],
  ])("derives a friendly name from user agent %s", (ua, expected) => {
    vi.stubGlobal("navigator", { userAgent: ua });
    expect(defaultBrowserPlayerName()).toBe(expected);
  });

  it("falls back to a generic name when navigator is unavailable", () => {
    vi.stubGlobal("navigator", undefined);
    expect(defaultBrowserPlayerName()).toBe("Browser Player");
  });
});

describe("BrowserAudioEngine unlock and gesture resume", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("unlocks both audio elements with silent WAV inside a gesture, then resets them", async () => {
    const onAutoplayBlocked = vi.fn();
    const { engine, audios } = makeEngine(onAutoplayBlocked);

    engine.unlock();
    // Synchronously inside the gesture both elements got the silent WAV and play().
    for (const a of audios) {
      expect(a.src.startsWith("data:audio/wav")).toBe(true);
      expect(a.playCalls).toBe(1);
    }
    expect(onAutoplayBlocked).toHaveBeenCalledWith(false);

    await flush();
    // Once the silent clip finishes, elements are paused and cleared for real media.
    for (const a of audios) {
      expect(a.paused).toBe(true);
      expect(a.src).toBe("");
    }
    engine.dispose();
  });

  it("never clobbers real media already loaded when unlock runs", async () => {
    const { engine, audios } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    engine.unlock();
    await flush();
    expect(audios[0].src).toBe("/media/local/t1.flac");
    expect(audios[0].playCalls).toBe(0);
    engine.dispose();
  });

  it("ignores unlock play() rejections and synchronous throws", async () => {
    const { engine, audios } = makeEngine();
    audios[0].playRejectWith = notAllowedError();
    audios[1].play = () => {
      throw new Error("restricted DOM shim");
    };
    expect(() => engine.unlock()).not.toThrow();
    await flush();
    // Failed unlock leaves the silent WAV in place; no unhandled rejection.
    expect(audios[0].src.startsWith("data:audio/wav")).toBe(true);
    engine.dispose();
  });

  it("resumeFromGesture without a loaded track just unlocks the elements", async () => {
    const { engine, audios } = makeEngine();
    await engine.resumeFromGesture();
    expect(audios[0].playCalls).toBe(1);
    expect(audios[1].playCalls).toBe(1);
    engine.dispose();
  });

  it("resumeFromGesture re-flags autoplay block when play() is still rejected", async () => {
    const onAutoplayBlocked = vi.fn();
    const { engine, audios } = makeEngine(onAutoplayBlocked);
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    audios[0].playRejectWith = notAllowedError();
    await engine.resumeFromGesture();
    expect(onAutoplayBlocked).toHaveBeenLastCalledWith(true);
    engine.dispose();
  });
});

describe("BrowserAudioEngine command edge cases", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("acks DISCONNECTED for any command after dispose", async () => {
    const { engine, audios, reports } = makeEngine();
    engine.dispose();
    expect(audios[0].src).toBe("");
    expect(audios[1].src).toBe("");
    await engine.handleCommand({ id: "c1", type: "play" });
    expect(reports.at(-1)).toMatchObject({
      cmdId: "c1",
      ok: false,
      errorCode: "DISCONNECTED",
    });
  });

  it("rejects set_uri without a media URL and reports LOAD_ERROR when load() throws", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri" });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c1", ok: false, errorCode: "INVALID_MEDIA" });

    audios[0].load = () => {
      throw new Error("decoder unavailable");
    };
    await engine.handleCommand({ id: "c2", type: "set_uri", media: makeMedia("t1") });
    expect(reports.at(-1)).toMatchObject({
      cmdId: "c2",
      ok: false,
      errorCode: "LOAD_ERROR",
      errorMessage: "decoder unavailable",
    });
    engine.dispose();
  });

  it("clears the standby preload on set_next_uri without media and on load failure", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 20 }) });
    await engine.handleCommand({ id: "c2", type: "play" });
    // Short track (<=25s) preloads the next track immediately.
    await engine.handleCommand({ id: "c3", type: "set_next_uri", media: makeMedia("t2") });
    expect(audios[1].src).toBe("/media/local/t2.flac");

    await engine.handleCommand({ id: "c4", type: "set_next_uri" });
    expect(audios[1].src).toBe("");
    expect(reports.at(-1)).toMatchObject({ cmdId: "c4", ok: true });

    audios[1].load = () => {
      throw new Error("preload failed");
    };
    await engine.handleCommand({ id: "c5", type: "set_next_uri", media: makeMedia("t3") });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c5", ok: false, errorCode: "LOAD_ERROR" });
    expect(audios[1].src).toBe("");
    engine.dispose();
  });

  it("acks NO_MEDIA when play arrives before any track is loaded", async () => {
    const { engine, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "play" });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c1", ok: false, errorCode: "NO_MEDIA" });
    engine.dispose();
  });

  it("acks a superseded play (AbortError) cleanly without flagging autoplay", async () => {
    const onAutoplayBlocked = vi.fn();
    const { engine, audios, reports } = makeEngine(onAutoplayBlocked);
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    const abort = new Error("play interrupted by pause");
    abort.name = "AbortError";
    audios[0].playRejectWith = abort;
    await engine.handleCommand({ id: "c2", type: "play" });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c2", ok: true });
    expect(reports.at(-1)?.state).toBeUndefined();
    expect(onAutoplayBlocked).not.toHaveBeenCalled();
    engine.dispose();
  });

  it("reports PLAYBACK_ERROR with stopped state for non-autoplay play failures", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    audios[0].playRejectWith = new Error("decode pipeline broke");
    await engine.handleCommand({ id: "c2", type: "play" });
    expect(reports.at(-1)).toMatchObject({
      cmdId: "c2",
      ok: false,
      errorCode: "PLAYBACK_ERROR",
      errorMessage: "decode pipeline broke",
      state: "stopped",
    });
    engine.dispose();
  });

  it("pause acks paused; stop resets position, clears standby, and acks stopped", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 20 }) });
    await engine.handleCommand({ id: "c2", type: "play" });
    await engine.handleCommand({ id: "c3", type: "set_next_uri", media: makeMedia("t2") });
    audios[0].currentTime = 12;

    await engine.handleCommand({ id: "c4", type: "pause" });
    expect(audios[0].paused).toBe(true);
    expect(reports.at(-1)).toMatchObject({ cmdId: "c4", ok: true, state: "paused" });

    await engine.handleCommand({ id: "c5", type: "stop" });
    audios[0].emit("pause");
    expect(audios[0].currentTime).toBe(0);
    expect(audios[1].src).toBe("");
    expect(reports.at(-1)).toMatchObject({ cmdId: "c5", ok: true, state: "stopped" });
    await engine.handleCommand({ id: "c6", type: "play" });
    expect(reports.at(-1)).toMatchObject({ state: "playing", trackUri: "/media/local/t1.flac" });
    engine.dispose();
  });

  it("stop still acks stopped when resetting currentTime throws before metadata loads", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    Object.defineProperty(audios[0], "currentTime", {
      get: () => 0,
      set: () => {
        throw new Error("no metadata yet");
      },
    });
    await engine.handleCommand({ id: "c2", type: "stop" });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c2", ok: true, state: "stopped" });
    engine.dispose();
  });

  it("rejects invalid seek positions and reports SEEK_ERROR when the element refuses", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });

    await engine.handleCommand({ id: "c2", type: "seek", positionSec: -5 });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c2", ok: false, errorCode: "INVALID_POSITION" });
    await engine.handleCommand({ id: "c3", type: "seek", positionSec: Number.NaN });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c3", ok: false, errorCode: "INVALID_POSITION" });

    // Missing position defaults to 0 and reports the paused state.
    await engine.handleCommand({ id: "c4", type: "seek" });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c4", ok: true, state: "paused" });

    Object.defineProperty(audios[0], "currentTime", {
      get: () => 0,
      set: () => {
        throw new Error("unseekable stream");
      },
    });
    await engine.handleCommand({ id: "c5", type: "seek", positionSec: 10 });
    expect(reports.at(-1)).toMatchObject({
      cmdId: "c5",
      ok: false,
      errorCode: "SEEK_ERROR",
      errorMessage: "unseekable stream",
    });
    engine.dispose();
  });

  it("seek while playing reports playing state", async () => {
    const { engine, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    await engine.handleCommand({ id: "c2", type: "play" });
    await engine.handleCommand({ id: "c3", type: "seek", positionSec: 30 });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c3", ok: true, state: "playing" });
    engine.dispose();
  });

  it("clamps volume to 0..100 and keeps the current volume when none is given", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_volume", volume: 150 });
    expect(audios[0].volume).toBe(1);
    expect(audios[1].volume).toBe(1);
    await engine.handleCommand({ id: "c2", type: "set_volume", volume: -20 });
    expect(audios[0].volume).toBe(0);
    await engine.handleCommand({ id: "c3", type: "set_volume", volume: 40 });
    await engine.handleCommand({ id: "c4", type: "set_volume" });
    expect(audios[0].volume).toBeCloseTo(0.4);
    expect(reports.at(-1)).toMatchObject({ cmdId: "c4", ok: true, volume: 40 });
    engine.dispose();
  });

  it("acks UNSUPPORTED_COMMAND for unknown command types", async () => {
    const { engine, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "teleport" } as unknown as PlayerCommand);
    expect(reports.at(-1)).toMatchObject({
      cmdId: "c1",
      ok: false,
      errorCode: "UNSUPPORTED_COMMAND",
      errorMessage: "unsupported command type: teleport",
    });
    engine.dispose();
  });

  it("reports a generic PLAYBACK_ERROR for non-Error rejections and sanitizes negative positions", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    audios[0].play = async () => {
      throw "decoder exploded"; // non-Error rejection from a restricted shim
    };
    await engine.handleCommand({ id: "c2", type: "play" });
    expect(reports.at(-1)).toMatchObject({
      cmdId: "c2",
      ok: false,
      errorCode: "PLAYBACK_ERROR",
      errorMessage: "Audio playback failed",
      state: "stopped",
    });

    audios[0].currentTime = -3; // bogus position before metadata loads
    await engine.handleCommand({ id: "c3", type: "pause" });
    expect(reports.at(-1)?.positionSec).toBe(0);
    engine.dispose();
  });
});

describe("BrowserAudioEngine media element events", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  const radio = makeMedia("radio:1", { url: "/media/radio/1", durationSec: 0, seekable: false });

  it("never reports playing while a pending radio start buffers and fails", async () => {
    vi.useFakeTimers();
    const { engine, audios: [audio], reports } = makeEngine();
    await engine.handleCommand({ id: "load", type: "set_uri", media: radio });
    let fail!: (error: Error) => void;
    audio.play = () => {
      audio.paused = false;
      return new Promise<void>((_, reject) => { fail = reject; });
    };
    const pending = engine.handleCommand({ id: "start", type: "play" });
    vi.advanceTimersByTime(5000);
    audio.emit("waiting");
    vi.advanceTimersByTime(5000);
    fail(new Error("stream failed"));
    await pending;
    vi.advanceTimersByTime(5000);
    expect(reports.map((r) => r.state)).toEqual(["buffering", "buffering", "stopped"]);
    engine.dispose();
  });

  it("suspends progress during stalls, resumes on playing and stops on error", async () => {
    vi.useFakeTimers();
    const { engine, audios: [audio], reports } = makeEngine();
    await engine.handleCommand({ id: "load", type: "set_uri", media: radio });
    await engine.handleCommand({ id: "start", type: "play" });
    audio.emit("waiting");
    vi.advanceTimersByTime(10000);
    expect(reports.at(-1)?.state).toBe("buffering");
    audio.emit("playing");
    audio.currentTime = 8;
    vi.advanceTimersByTime(5000);
    expect(reports.at(-1)).toMatchObject({ state: "playing", positionSec: 8 });
    audio.emit("error");
    vi.advanceTimersByTime(5000);
    expect(reports.at(-1)?.state).toBe("stopped");
    engine.dispose();
  });

  it("keeps radio attached on pause but unloads it on stop and ignores delayed events", async () => {
    const { engine, audios: [audio], reports } = makeEngine();
    await engine.handleCommand({ id: "load", type: "set_uri", media: radio });
    await engine.handleCommand({ id: "start", type: "play" });
    await engine.handleCommand({ id: "pause", type: "pause" });
    expect(audio.src).toBe(radio.url);
    await engine.handleCommand({ id: "resume", type: "play" });
    await engine.handleCommand({ id: "stop", type: "stop" });
    for (const event of ["pause", "waiting", "playing", "error", "ended"]) audio.emit(event);
    expect(reports.at(-1)).toMatchObject({ cmdId: "stop", state: "stopped" });
    expect(audio.src).toBe("");
    expect(audio.loadCalls).toBe(2);
    await engine.handleCommand({ id: "bare", type: "play" });
    expect(reports.at(-1)?.errorCode).toBe("NO_MEDIA");
    await engine.handleCommand({ id: "reload", type: "set_uri", media: radio });
    audio.emit("pause"); // A queued pause from the previous source.
    expect(reports.at(-1)).toMatchObject({ cmdId: "reload", state: "buffering" });
    await engine.handleCommand({ id: "restart", type: "play" });
    expect(audio.src).toBe(radio.url);
    expect(audio.loadCalls).toBe(3);
    expect(reports.at(-1)).toMatchObject({ state: "playing", trackUri: radio.url });
    engine.dispose();
  });

  it("does not confirm a replacement stream when an earlier play resolves", async () => {
    const { engine, audios: [audio], reports } = makeEngine();
    await engine.handleCommand({ id: "load", type: "set_uri", media: radio });
    let finish!: () => void;
    audio.play = () => new Promise<void>((resolve) => { finish = resolve; });
    const pending = engine.handleCommand({ id: "start", type: "play" });
    await engine.handleCommand({ id: "reload", type: "set_uri", media: radio });
    finish();
    await pending;
    expect(reports.at(-1)).toMatchObject({ cmdId: "start", ok: true });
    expect(reports.at(-1)?.state).toBeUndefined();
    engine.dispose();
  });

  it("maps playing/waiting/pause/error events to live state reports", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    await engine.handleCommand({ id: "c2", type: "play" });

    audios[0].emit("waiting");
    expect(reports.at(-1)).toMatchObject({ state: "buffering", trackUri: "/media/local/t1.flac" });
    audios[0].emit("playing");
    expect(reports.at(-1)).toMatchObject({ state: "playing" });
    audios[0].pause();
    audios[0].emit("pause");
    expect(reports.at(-1)).toMatchObject({ state: "paused" });
    audios[0].emit("error");
    expect(reports.at(-1)).toMatchObject({ state: "stopped" });
    engine.dispose();
  });

  it("reports stopped when the track ends with nothing preloaded", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    await engine.handleCommand({ id: "c2", type: "play" });
    audios[0].emit("ended");
    await flush();
    expect(reports.at(-1)).toMatchObject({ state: "stopped", trackUri: "/media/local/t1.flac" });
    engine.dispose();
  });

  it("defers standby preload until ~20s before the end, then loads via the progress tick", async () => {
    vi.useFakeTimers();
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 180 }) });
    await engine.handleCommand({ id: "c2", type: "play" });
    await engine.handleCommand({ id: "c3", type: "set_next_uri", media: makeMedia("t2") });
    expect(audios[1].src).toBe("");

    audios[0].currentTime = 165; // 15s remaining -> inside the preload window
    vi.advanceTimersByTime(5000);
    expect(audios[1].src).toBe("/media/local/t2.flac");
    expect(audios[1].loadCalls).toBe(1);
    expect(reports.at(-1)).toMatchObject({ state: "playing", trackUri: "/media/local/t1.flac" });
    engine.dispose();
  });

  it("does not carry progress or retry a pending gapless start after stop", async () => {
    vi.useFakeTimers();
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "load", type: "set_uri", media: makeMedia("t1", { durationSec: 20 }) });
    await engine.handleCommand({ id: "start", type: "play" });
    await engine.handleCommand({ id: "next", type: "set_next_uri", media: makeMedia("t2") });
    let fail!: (error: Error) => void;
    audios[1].play = () => {
      audios[1].paused = false;
      return new Promise<void>((_, reject) => { fail = reject; });
    };
    audios[0].emit("ended");
    vi.advanceTimersByTime(5000);
    expect(reports.at(-1)?.cmdId).toBe("next");
    await engine.handleCommand({ id: "stop", type: "stop" });
    fail(new Error("interrupted"));
    await vi.advanceTimersByTimeAsync(0);
    expect(audios[1].loadCalls).toBe(1);
    expect(reports.at(-1)?.state).toBe("stopped");
    engine.dispose();
  });

  it("promotes an already-preloaded standby without reopening the connection", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 20 }) });
    await engine.handleCommand({ id: "c2", type: "play" });
    await engine.handleCommand({ id: "c3", type: "set_next_uri", media: makeMedia("t2") });
    expect(audios[1].loadCalls).toBe(1);

    audios[0].emit("ended");
    await flush();
    expect(audios[1].paused).toBe(false);
    expect(audios[1].loadCalls).toBe(1); // no reload: gapless swap reuses the socket
    expect(audios[0].src).toBe("");
    expect(reports.at(-1)).toMatchObject({ state: "playing", trackUri: "/media/local/t2.flac" });
    engine.dispose();
  });

  it("flags autoplay block when the promoted track cannot start", async () => {
    const onAutoplayBlocked = vi.fn();
    const { engine, audios, reports } = makeEngine(onAutoplayBlocked);
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 20 }) });
    await engine.handleCommand({ id: "c2", type: "play" });
    await engine.handleCommand({ id: "c3", type: "set_next_uri", media: makeMedia("t2") });
    audios[1].playRejectWith = notAllowedError();
    audios[0].emit("ended");
    await flush();
    expect(onAutoplayBlocked).toHaveBeenCalledWith(true);
    expect(reports.at(-1)).toMatchObject({ state: "stopped", trackUri: "/media/local/t2.flac" });
    engine.dispose();
  });

  it("retries a stale preloaded socket once and recovers playback", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 20 }) });
    await engine.handleCommand({ id: "c2", type: "play" });
    await engine.handleCommand({ id: "c3", type: "set_next_uri", media: makeMedia("t2") });
    audios[1].playRejectOnce = new Error("stale socket");
    audios[0].emit("ended");
    await flush();
    expect(audios[1].loadCalls).toBe(2); // fresh load before the retry
    expect(audios[1].paused).toBe(false);
    expect(reports.at(-1)).toMatchObject({ state: "playing", trackUri: "/media/local/t2.flac" });
    engine.dispose();
  });

  it("falls back to the previous URI when the gapless retry also fails", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 20 }) });
    await engine.handleCommand({ id: "c2", type: "play" });
    await engine.handleCommand({ id: "c3", type: "set_next_uri", media: makeMedia("t2") });
    audios[1].playRejectWith = new Error("socket dead");
    audios[0].emit("ended");
    await flush();
    // Server fallback auto-advance keys off the previous track URI.
    expect(reports.at(-1)).toMatchObject({ state: "stopped", trackUri: "/media/local/t1.flac" });
    engine.dispose();
  });
});

describe("BrowserAudioEngine duration reporting", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("trusts a plausible element duration over server metadata", async () => {
    const { engine, audios, reports } = makeEngine();
    audios[0].duration = 182;
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 180 }) });
    expect(reports.at(-1)?.durationSec).toBe(182);
    engine.dispose();
  });

  it("rejects bogus element durations that deviate wildly from server metadata", async () => {
    const { engine, audios, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 180 }) });
    audios[0].duration = 24347.9; // 0xFFFFFFFF WAV header
    audios[0].emit("playing");
    expect(reports.at(-1)?.durationSec).toBe(180);
    audios[0].duration = 1; // initial fMP4 fragment
    audios[0].emit("waiting");
    expect(reports.at(-1)?.durationSec).toBe(180);
    engine.dispose();
  });

  it("uses server metadata when the element reports no finite duration", async () => {
    const { engine, audios, reports } = makeEngine();
    audios[0].duration = Number.NaN;
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1", { durationSec: 180 }) });
    expect(reports.at(-1)?.durationSec).toBe(180);
    engine.dispose();
  });

  it("omits duration when neither element nor metadata knows it", async () => {
    const { engine, audios, reports } = makeEngine();
    audios[0].duration = 0;
    await engine.handleCommand({ id: "c1", type: "play" });
    expect(reports.at(-1)?.durationSec).toBeUndefined();
    engine.dispose();
  });
});

describe("BrowserAudioEngine media session integration", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("registers transport handlers and forwards actions including seekto", async () => {
    const { handlers } = stubMediaSession();
    const onMediaSessionAction = vi.fn();
    const audios: FakeAudio[] = [];
    const engine = new BrowserAudioEngine({
      audioFactory: () => {
        const a = new FakeAudio();
        audios.push(a);
        return a;
      },
      onReportState: () => {},
      onMediaSessionAction,
    });

    for (const action of ["play", "pause", "previoustrack", "nexttrack"] as const) {
      expect(handlers.get(action)).toBeTypeOf("function");
      handlers.get(action)!({});
      expect(onMediaSessionAction).toHaveBeenCalledWith(action);
    }
    handlers.get("seekto")!({ seekTime: 42 });
    expect(onMediaSessionAction).toHaveBeenCalledWith("seekto", 42);
    onMediaSessionAction.mockClear();
    handlers.get("seekto")!({});
    expect(onMediaSessionAction).not.toHaveBeenCalled();

    engine.dispose();
    // dispose clears every handler so a dead engine never receives OS media keys.
    for (const action of ["play", "pause", "previoustrack", "nexttrack", "seekto"]) {
      expect(handlers.get(action)).toBeNull();
    }
  });

  it("publishes metadata with resolved artwork and playback state transitions", async () => {
    const { ms } = stubMediaSession();
    const audios: FakeAudio[] = [];
    const engine = new BrowserAudioEngine({
      audioFactory: () => {
        const a = new FakeAudio();
        audios.push(a);
        return a;
      },
      onReportState: () => {},
      resolveUrl: (u) => `http://kamek:4320${u}`,
    });

    await engine.handleCommand({
      id: "c1",
      type: "set_uri",
      media: makeMedia("t1", { artworkUrl: "/media/art/t1.jpg" }),
    });
    expect(ms.metadata).toMatchObject({
      init: {
        title: "Title t1",
        artist: "Artist",
        album: "Album",
        artwork: [{ src: "http://kamek:4320/media/art/t1.jpg" }],
      },
    });

    await engine.handleCommand({ id: "c2", type: "play" });
    audios[0].emit("playing");
    expect(ms.playbackState).toBe("playing");
    audios[0].pause();
    audios[0].emit("pause");
    expect(ms.playbackState).toBe("paused");
    audios[0].emit("ended");
    await flush();
    expect(ms.playbackState).toBe("none");
    engine.dispose();
  });

  it("survives browsers that reject unsupported media session actions", async () => {
    stubMediaSession((action) => {
      if (action === "previoustrack" || action === "seekto") {
        throw new Error("unsupported action");
      }
    });
    const { engine, reports } = makeEngine();
    await engine.handleCommand({ id: "c1", type: "set_uri", media: makeMedia("t1") });
    expect(reports.at(-1)).toMatchObject({ cmdId: "c1", ok: true });
    expect(() => engine.dispose()).not.toThrow();
  });
});
