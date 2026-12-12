import { describe, expect, it } from "vitest";
import type { Track, ZoneSnapshot } from "@/api/types";
import { buildSignalPath } from "@/lib/signalPath";

const flacHiResTrack: Track = {
  id: "tr-1",
  albumId: "al-1",
  title: "So What",
  artist: "Miles Davis",
  album: "Kind of Blue",
  durationSec: 562,
  mime: "audio/flac",
  ext: ".flac",
  sampleRate: 96_000,
  bitDepth: 24,
  channels: 2,
  source: "local",
  provider: "local",
};

const dsdTrack: Track = {
  ...flacHiResTrack,
  id: "tr-dsd",
  mime: "audio/dsf",
  ext: ".dsf",
  sampleRate: 2_822_400,
  bitDepth: 1,
};

function makeZone(overrides: Partial<ZoneSnapshot> = {}): ZoneSnapshot {
  return {
    zoneId: "zone-1",
    revision: 1,
    renderer: {
      id: "zone-1",
      name: "WiiM Pro",
      manufacturer: "Linkplay",
      model: "WiiM Pro",
      host: "192.168.1.50",
      location: "http://192.168.1.50:49152/description.xml",
      kind: "openhome",
      hasVolume: true,
      supportsSetNext: true,
      supportsSeek: true,
      supportsEvents: true,
    },
    state: "playing",
    positionSec: 12,
    positionUpdatedAt: "2026-11-29T00:00:00Z",
    durationSec: 562,
    volume: 65,
    muted: false,
    shuffle: false,
    repeat: "off",
    activeQuality: "original",
    queue: [],
    currentIndex: -1,
    gaplessArmed: false,
    eventsActive: true,
    ...overrides,
  };
}

const radioTrack: Track = {
  id: "radio:jazz-fm",
  source: "radio",
  title: "Jazz FM",
  artist: "",
  album: "Internet Radio",
  durationSec: 0,
  mime: "audio/mpeg",
  ext: "",
};

describe("buildSignalPath", () => {
  it.each([
    ["upnp", "UPnP / DLNA AVTransport"],
    ["openhome", "OpenHome Media"],
    ["cast", "Google Cast"],
    ["player", "HTTP Audio Stream"],
  ] as const)("shows a live relay path for a %s radio renderer", (kind, transportTitle) => {
    const { pathStatus, stages } = buildSignalPath({
      track: radioTrack,
      zone: makeZone({ renderer: { ...makeZone().renderer, kind }, gaplessArmed: true }),
      isBrowserActive: false,
      streamMode: "direct",
    });

    expect(pathStatus.label).toBe("Live");
    expect(stages.map(({ title }) => title)).toEqual([
      "Internet Radio", "Server Relay", transportTitle, "WiiM Pro",
    ]);
    expect(stages[0].detail).toBe("MPEG audio");
    expect(stages[2].detail).toBe("Live stream");
  });

  it.each([
    ["audio/flac", "FLAC"],
    ["audio/ogg", "Ogg"],
    [" Audio/AAC; charset=binary", "AAC"],
    ["application/octet-stream", "Stream format unknown"],
    ["", "Stream format unknown"],
  ])("relays the radio stream (%s) when lossy quality is configured but not active", (mime, detail) => {
    const { pathStatus, stages } = buildSignalPath({
      track: { ...radioTrack, mime },
      zone: makeZone({ audioQuality: "opus_160", activeQuality: "original" }),
      isBrowserActive: true,
      localOutput: { deviceName: "Built-in Speakers", exclusive: false },
    });

    expect(pathStatus.label).toBe("Live");
    expect(stages[0]).toMatchObject({ title: "Internet Radio", detail });
    expect(stages.slice(1).map(({ title }) => title)).toEqual([
      "Server Relay", "HTTP Audio Stream", "OS Mixer", "Built-in Speakers",
    ]);
    expect(stages[1].detail).toBe("Tacet serves the live stream");
    expect(stages[1].meta).toBeUndefined();
  });

  it.each([
    ["audio/opus", "Opus"],
    ["audio/aac", "AAC"],
  ])("shows a live %s encode when the zone reports active lossy quality", (protocol, codec) => {
    const { pathStatus, stages } = buildSignalPath({
      track: radioTrack,
      zone: makeZone({
        audioQuality: "opus_256",
        activeQuality: "opus_128",
        renderer: { ...makeZone().renderer, sinkProtocols: [protocol] },
      }),
      isBrowserActive: false,
      streamMode: "direct",
    });

    expect(pathStatus.label).toBe("Transcoded");
    expect(stages.map(({ title }) => title)).toEqual([
      "Internet Radio", "Server Relay", "OpenHome Media", "WiiM Pro",
    ]);
    expect(stages[0].meta).toBeUndefined();
    expect(stages[1]).toMatchObject({ detail: `Live ${codec} encode`, meta: "128 kbps", accent: "amber" });
    expect(stages[2].detail).toBe("Live stream");
  });

  it("separates sampled upstream audio and HLS remux from the output encode", () => {
    const { stages } = buildSignalPath({
      track: radioTrack, zone: makeZone({ activeQuality: "opus_128" }), isBrowserActive: false,
      radioFacts: { delivery: "hls", codec: "aac", profile: "AAC-LC", sampleRate: 48000,
        channels: 2, bitrateKbps: 323, bitrateSource: "measured" },
    });
    expect(stages[0]).toMatchObject({ detail: "AAC-LC · 48 kHz · Stereo", meta: "≈323 kbps (catalog sample)" });
    expect(stages[1].detail).toBe("HLS → continuous AAC · remux without re-encoding");
    expect(stages[2]).toMatchObject({ title: "Transcoded Output", meta: "128 kbps" });
  });

  it("labels the station-advertised rate without inventing probe facts", () => {
    const { stages } = buildSignalPath({
      track: radioTrack, zone: makeZone(), isBrowserActive: false,
      radioFacts: { delivery: "direct", bitrateKbps: 128, bitrateSource: "icy-br" },
    });
    expect(stages[0]).toMatchObject({ detail: "Live stream", meta: "128 kbps (station-advertised)" });
    expect(stages[1].detail).toBe("Direct stream · unchanged");
  });

  it("builds a lossless hi-res path for local FLAC over OpenHome", () => {
    const { pathStatus, stages } = buildSignalPath({
      track: flacHiResTrack,
      zone: makeZone(),
      isBrowserActive: false,
    });

    expect(pathStatus.label).toBe("Lossless · Hi-Res");
    expect(stages.map((s) => s.title)).toEqual([
      "Local File",
      "Bit-Perfect Pass-Through",
      "OpenHome Media",
      "WiiM Pro",
    ]);
  });

  it("reports Qobuz Handoff vs Relay for UPnP and forces Relay on OpenHome", () => {
    const qobuzTrack: Track = { ...flacHiResTrack, provider: "qobuz", source: "qobuz" };
    const upnpZone = makeZone({
      renderer: { ...makeZone().renderer, kind: "upnp" },
    });

    const handoff = buildSignalPath({
      track: qobuzTrack,
      zone: upnpZone,
      isBrowserActive: false,
      streamMode: "direct",
    });
    expect(handoff.stages[0].title).toBe("Qobuz Stream");
    expect(handoff.stages[2]).toMatchObject({
      title: "UPnP / DLNA AVTransport",
      meta: "Handoff",
    });

    const relay = buildSignalPath({
      track: qobuzTrack,
      zone: upnpZone,
      isBrowserActive: false,
      streamMode: "relay",
    });
    expect(relay.stages[2].meta).toBe("Relay");

    const openHome = buildSignalPath({
      track: qobuzTrack,
      zone: makeZone(),
      isBrowserActive: false,
      streamMode: "direct",
    });
    expect(openHome.stages[2]).toMatchObject({
      title: "OpenHome Media",
      meta: "Relay",
    });
  });

  it("includes DSD-to-PCM WAV stage when activeQuality is wav", () => {
    const { pathStatus, stages } = buildSignalPath({
      track: dsdTrack,
      zone: makeZone({ activeQuality: "wav" }),
      isBrowserActive: false,
    });

    expect(pathStatus.label).toBe("Lossless · Hi-Res");
    expect(stages[1]).toMatchObject({
      title: "DSD → PCM Decode",
      detail: "24-bit / 88.2 kHz PCM",
      meta: "WAV",
    });
  });

  it("marks Opus transcoding as Transcoded with bitrate metadata", () => {
    const { pathStatus, stages } = buildSignalPath({
      track: flacHiResTrack,
      zone: makeZone({ activeQuality: "opus_160" }),
      isBrowserActive: true,
    });

    expect(pathStatus.label).toBe("Transcoded");
    expect(stages[1]).toMatchObject({
      title: "Opus Transcode",
      meta: "160 kbps",
      accent: "amber",
    });
  });

  it("describes Exclusive DAC vs OS Mixer on local playback and hides OpenHome", () => {
    const exclusive = buildSignalPath({
      track: flacHiResTrack,
      zone: makeZone(),
      isBrowserActive: true,
      localOutput: { deviceName: "Schiit Modi", exclusive: true },
    });
    expect(exclusive.stages.map((s) => s.title)).toEqual([
      "Local File",
      "Bit-Perfect Pass-Through",
      "HTTP Audio Stream",
      "Schiit Modi",
    ]);
    expect(exclusive.stages.at(-1)).toMatchObject({
      detail: "Direct hardware output",
      meta: "Exclusive",
      accent: "emerald",
    });

    const shared = buildSignalPath({
      track: flacHiResTrack,
      zone: makeZone(),
      isBrowserActive: true,
      localOutput: { deviceName: "MacBook Speakers", exclusive: false },
    });
    expect(shared.stages.some((s) => s.title === "OS Mixer")).toBe(true);
    expect(shared.stages.at(-1)?.meta).toBeUndefined();
  });

  it("shows the CD-quality Qobuz source a transcode actually fetches", () => {
    const qobuzTrack: Track = { ...flacHiResTrack, provider: "qobuz", source: "qobuz" };
    const { stages } = buildSignalPath({
      track: qobuzTrack,
      zone: makeZone({ activeQuality: "opus_160" }),
      isBrowserActive: true,
      qobuzMaxQuality: "flac_24_192",
    });

    expect(stages[0]).toMatchObject({
      title: "Qobuz Stream",
      detail: "FLAC 16-bit / 44.1 kHz",
      meta: "Stereo",
    });
  });

  it("clamps the reported Qobuz source to the configured max quality", () => {
    const qobuzTrack: Track = { ...flacHiResTrack, provider: "qobuz", source: "qobuz" };
    const { stages } = buildSignalPath({
      track: qobuzTrack,
      zone: makeZone({ activeQuality: "opus_96" }),
      isBrowserActive: true,
      qobuzMaxQuality: "mp3_320",
    });

    expect(stages[0]).toMatchObject({
      detail: "MP3 320 kbps",
      meta: "Stereo",
    });
  });

  it("shows the catalog best Qobuz source for WAV transcodes", () => {
    // WAV transcodes ask Qobuz for the best available master, so the catalog
    // best format is what actually gets fetched.
    const qobuzTrack: Track = { ...flacHiResTrack, provider: "qobuz", source: "qobuz" };
    const { stages } = buildSignalPath({
      track: qobuzTrack,
      zone: makeZone({ activeQuality: "wav" }),
      isBrowserActive: true,
      qobuzMaxQuality: "flac_24_192",
    });

    expect(stages[0]).toMatchObject({
      detail: "FLAC 24-bit / 96 kHz",
    });
  });

  it("keeps the catalog best format for Qobuz passthrough", () => {
    const qobuzTrack: Track = { ...flacHiResTrack, provider: "qobuz", source: "qobuz" };
    const { stages } = buildSignalPath({
      track: qobuzTrack,
      zone: makeZone({ activeQuality: "original" }),
      isBrowserActive: true,
      qobuzMaxQuality: "flac_24_192",
    });

    expect(stages[0]).toMatchObject({
      detail: "FLAC 24-bit / 96 kHz",
    });
  });

  it("identifies Google Cast transport", () => {
    const { stages } = buildSignalPath({
      track: flacHiResTrack,
      zone: makeZone({
        renderer: { ...makeZone().renderer, kind: "cast", name: "Living Room Speaker" },
      }),
      isBrowserActive: false,
    });

    expect(stages[2]).toMatchObject({
      title: "Google Cast",
      detail: "Cast media session",
    });
  });
});
