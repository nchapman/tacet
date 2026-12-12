import { fmtQuality, isHiResOutput, rendererLossyCodec } from "@/api/format";
import type {
  AudioQuality,
  QobuzQuality,
  RadioStreamFacts,
  StreamMode,
  Track,
  ZoneSnapshot,
} from "@/api/types";
import { INTERNET_RADIO_LABEL, isInternetRadio, radioStreamFormat } from "@/lib/internetRadio";
import { desktop, localPlayerLabel } from "@/lib/platform";

export type SignalStageIcon =
  | "cloud"
  | "hardDrive"
  | "cpu"
  | "waves"
  | "radio"
  | "sliders"
  | "speaker";

export interface SignalPathStage {
  icon: SignalStageIcon;
  title: string;
  detail: string;
  meta?: string;
  accent?: "emerald" | "sky" | "amber" | "neutral";
}

export interface SignalPathStatus {
  label: string;
  dot: string;
  pill: string;
  spine: string;
}

export interface SignalPathInput {
  track: Track;
  zone: ZoneSnapshot | null;
  isBrowserActive: boolean;
  localOutput?: { deviceName?: string; exclusive?: boolean };
  streamMode?: StreamMode;
  radioFacts?: RadioStreamFacts;
  /** Configured Qobuz max quality; transcodes clamp their source fetch to it. */
  qobuzMaxQuality?: QobuzQuality;
}

/** Qobuz format hierarchy; higher rank = more resolution/bandwidth. */
const QOBUZ_QUALITY_RANK: Record<QobuzQuality, number> = {
  mp3_320: 1,
  flac_16_44: 2,
  flac_24_96: 3,
  flac_24_192: 4,
};

const QOBUZ_FORMAT_LABELS: Record<QobuzQuality, string> = {
  mp3_320: "MP3 320 kbps",
  flac_16_44: "FLAC 16-bit / 44.1 kHz",
  flac_24_96: "FLAC 24-bit / 96 kHz",
  flac_24_192: "FLAC 24-bit / 192 kHz",
};

/**
 * Qobuz source format the server fetches for lossy transcodes, mirroring the
 * server-side policy: CD-quality FLAC feeds Opus/AAC. WAV transcodes and
 * passthrough ask Qobuz for the best available master, which is the catalog
 * best (Qobuz falls back gracefully when a format is unavailable).
 */
function preferredQobuzFormat(activeQ: AudioQuality): QobuzQuality | null {
  if (activeQ.startsWith("opus_")) return "flac_16_44";
  return null;
}

/** Never requests a Qobuz format above the configured max quality. */
function clampQobuzFormat(preferred: QobuzQuality, ceiling?: QobuzQuality): QobuzQuality {
  if (!ceiling || !(ceiling in QOBUZ_QUALITY_RANK)) return preferred;
  return QOBUZ_QUALITY_RANK[preferred] > QOBUZ_QUALITY_RANK[ceiling] ? ceiling : preferred;
}

function fmtSize(bytes?: number): string {
  if (!bytes || bytes <= 0) return "";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

function fmtChannels(channels?: number): string {
  if (!channels || channels <= 0) return "";
  if (channels === 1) return "Mono";
  if (channels === 2) return "Stereo";
  if (channels === 6) return "5.1";
  return `${channels}ch`;
}

function radioBitrate(facts?: RadioStreamFacts): string | undefined {
  if (!facts?.bitrateKbps) return undefined;
  const rate = `${facts.bitrateKbps} kbps`;
  if (facts.bitrateSource === "measured") return `≈${rate} (catalog sample)`;
  if (facts.bitrateSource === "icy-br") return `${rate} (station-advertised)`;
  return rate;
}

function isLosslessTrack(track: Track): boolean {
  const mime = (track.mime || "").toLowerCase();
  const ext = (track.ext || "").toLowerCase();
  return (
    mime.includes("flac") ||
    mime.includes("wav") ||
    mime.includes("aiff") ||
    mime.includes("alac") ||
    mime.includes("dsd") ||
    mime.includes("dsf") ||
    ext === ".flac" ||
    ext === ".wav" ||
    ext === ".aiff" ||
    ext === ".aif" ||
    ext === ".dsf" ||
    ext === ".dff"
  );
}

function opusBitrate(q: AudioQuality): string {
  switch (q) {
    case "opus_96":
      return "96 kbps";
    case "opus_128":
      return "128 kbps";
    case "opus_160":
      return "160 kbps";
    case "opus_256":
      return "256 kbps";
    default:
      return "";
  }
}

/**
 * Pure builder for the audio Signal Path popover stages and summary status badge.
 */
export function buildSignalPath({
  track,
  zone,
  isBrowserActive,
  localOutput,
  streamMode,
  radioFacts,
  qobuzMaxQuality,
}: SignalPathInput): { pathStatus: SignalPathStatus; stages: SignalPathStage[] } {
  const provider = (track.provider || track.source || "local").toLowerCase();
  const isRadio = isInternetRadio(track);
  const isQobuz = !isRadio && provider === "qobuz";
  const activeQ: AudioQuality = zone?.activeQuality || "original";
  const isOpus = activeQ.startsWith("opus_");
  const codec = isOpus ? rendererLossyCodec(zone?.renderer) ?? "opus" : null;
  const isWav = activeQ === "wav";
  const losslessSource = !isRadio && isLosslessTrack(track);
  const hiResOut = isHiResOutput(track, activeQ);

  const pathStatus: SignalPathStatus = isOpus
    ? {
        label: "Transcoded",
        dot: "bg-amber-400 shadow-[0_0_8px_rgba(251,191,36,0.65)]",
        pill: "border-amber-400/20 bg-amber-400/[0.08] text-amber-300/95",
        spine: "from-amber-400/35 via-amber-400/20 to-white/[0.08]",
      }
    : losslessSource
      ? {
          label: hiResOut ? "Lossless · Hi-Res" : "Lossless",
          dot: "bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.65)]",
          pill: "border-emerald-400/20 bg-emerald-400/[0.08] text-emerald-300/95",
          spine: "from-emerald-400/35 via-emerald-400/20 to-white/[0.08]",
        }
      : {
          label: isRadio ? "Live" : "Direct",
          dot: "bg-sky-400 shadow-[0_0_8px_rgba(56,189,248,0.65)]",
          pill: "border-sky-400/20 bg-sky-400/[0.08] text-sky-300/95",
          spine: "from-sky-400/35 via-sky-400/20 to-white/[0.08]",
        };

  const sourceQuality = fmtQuality(track);
  const sourceMeta = [fmtChannels(track.channels), !isQobuz ? fmtSize(track.size) : ""]
    .filter(Boolean)
    .join(" · ");

  // Opus/AAC transcodes fetch a specific (cheaper) Qobuz source format; show that
  // instead of the track's best available format so the path tells the truth.
  const transcodePreferred = isQobuz && isOpus ? preferredQobuzFormat(activeQ) : null;
  const transcodeSource = transcodePreferred
    ? clampQobuzFormat(transcodePreferred, qobuzMaxQuality)
    : null;
  const radioFormat = radioFacts && [
    radioFacts.profile || radioFacts.codec?.toUpperCase(),
    radioFacts.sampleRate ? `${radioFacts.sampleRate / 1000} kHz` : "",
    fmtChannels(radioFacts.channels),
  ].filter(Boolean).join(" · ");
  const stages: SignalPathStage[] = [
    isRadio
      ? {
          icon: "radio",
          title: INTERNET_RADIO_LABEL,
          detail: radioFacts ? radioFormat || "Live stream" : radioStreamFormat(track) || "Stream format unknown",
          meta: radioBitrate(radioFacts),
          accent: "sky",
        }
      : {
          icon: isQobuz ? "cloud" : "hardDrive",
          title: isQobuz ? "Qobuz Stream" : "Local File",
          detail: transcodeSource
            ? QOBUZ_FORMAT_LABELS[transcodeSource]
            : sourceQuality || (isQobuz ? "Qobuz catalog" : "Local storage"),
          meta: transcodeSource
            ? fmtChannels(track.channels) || undefined
            : sourceMeta || undefined,
          accent: isQobuz ? "sky" : "emerald",
        },
  ];

  if (isRadio && radioFacts) {
    stages.push({
      icon: "cloud",
      title: "Server Relay",
      detail: {
        direct: "Direct stream · unchanged",
        playlist: "Playlist resolved · unchanged audio",
        hls: "HLS → continuous AAC · remux without re-encoding",
      }[radioFacts.delivery],
      accent: "sky",
    });
    if (codec) stages.push({
      icon: "cpu",
      title: "Transcoded Output",
      detail: `Live ${codec === "aac" ? "AAC" : "Opus"} encode`,
      meta: opusBitrate(activeQ),
      accent: "amber",
    });
  } else if (isRadio) {
    stages.push({
      icon: "cloud",
      title: "Server Relay",
      detail: codec ? `Live ${codec === "aac" ? "AAC" : "Opus"} encode` : "Tacet serves the live stream",
      meta: codec ? opusBitrate(activeQ) : undefined,
      accent: codec ? "amber" : "sky",
    });
  } else if (isOpus) {
    stages.push({
      icon: "cpu",
      title: codec === "aac" ? "AAC Transcode" : "Opus Transcode",
      detail: codec === "aac" ? "ffmpeg aac · ADTS" : "ffmpeg libopus · 48 kHz",
      meta: opusBitrate(activeQ),
      accent: "amber",
    });
  } else if (isWav) {
    const wavDetail =
      track.bitDepth === 1
        ? "24-bit / 88.2 kHz PCM"
        : track.bitDepth && track.sampleRate
          ? `${track.bitDepth > 16 ? 24 : 16}-bit / ${(track.sampleRate / 1000).toFixed(track.sampleRate % 1000 === 0 ? 0 : 1)} kHz PCM`
          : "Uncompressed PCM";
    stages.push({
      icon: "waves",
      title: track.bitDepth === 1 ? "DSD → PCM Decode" : "PCM Decode",
      detail: wavDetail,
      meta: "WAV",
      accent: "emerald",
    });
  } else {
    stages.push({
      icon: "waves",
      title: "Bit-Perfect Pass-Through",
      detail: "No resampling or DSP",
      meta: "Original",
      accent: losslessSource ? "emerald" : "neutral",
    });
  }

  if (zone) {
    const isPlayerKind = zone.renderer.kind === "player";
    const isLocalPlayback = isPlayerKind || isBrowserActive;
    if (isLocalPlayback) {
      stages.push({
        icon: "radio",
        title: "HTTP Audio Stream",
        detail: isRadio ? "Live stream" : isOpus ? "Transcoded stream" : "Direct lossless stream",
        meta: isRadio ? undefined : isQobuz ? "Relay" : "LAN HTTP",
        accent: "neutral",
      });
    } else {
      const isCastKind = zone.renderer.kind === "cast";
      const isOpenHomeKind = zone.renderer.kind === "openhome";
      const deliveryTag = isRadio
        ? undefined
        : isQobuz
          ? !isOpenHomeKind && streamMode === "direct" && !isOpus && !isWav
            ? "Handoff"
            : "Relay"
          : "LAN HTTP";
      const transportTitle = isCastKind
        ? "Google Cast"
        : isOpenHomeKind
          ? "OpenHome Media"
          : "UPnP / DLNA AVTransport";
      const transportDetail = isRadio
        ? "Live stream"
        : isCastKind
          ? "Cast media session"
          : isOpenHomeKind
            ? "On-device Playlist · Gapless"
            : zone.gaplessArmed
              ? "Gapless armed"
              : zone.renderer.supportsSetNext
                ? "Gapless ready"
                : "Standard transport";
      stages.push({
        icon: "radio",
        title: transportTitle,
        detail: transportDetail,
        meta: deliveryTag,
        accent: "neutral",
      });
    }

    if (isBrowserActive && localOutput && !localOutput.exclusive) {
      stages.push({
        icon: "sliders",
        title: "OS Mixer",
        detail: "Shared system audio",
        meta: "Shared",
        accent: "neutral",
      });
    }

    const rendererFallback =
      zone.renderer.kind === "openhome"
        ? "OpenHome Renderer"
        : zone.renderer.kind === "cast"
          ? "Google Cast Renderer"
          : "UPnP Renderer";
    const rendererName = isBrowserActive
      ? localOutput?.deviceName || localPlayerLabel
      : zone.renderer.name;
    const rendererSub = isBrowserActive && localOutput
      ? localOutput.exclusive
        ? "Direct hardware output"
        : localOutput.deviceName
          ? localPlayerLabel
          : "System Default"
      : isPlayerKind
        ? desktop
          ? "System default audio"
          : "Browser audio output"
        : isBrowserActive
          ? "Direct audio output"
          : [zone.renderer.manufacturer, zone.renderer.model].filter(Boolean).join(" ") ||
            zone.renderer.host ||
            rendererFallback;

    stages.push({
      icon: "speaker",
      title: rendererName,
      detail: rendererSub,
      meta: isBrowserActive && localOutput?.exclusive ? "Exclusive" : undefined,
      accent: isBrowserActive && localOutput?.exclusive ? "emerald" : "neutral",
    });
  }

  return { pathStatus, stages };
}
