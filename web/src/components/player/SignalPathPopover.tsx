import { skipToken, useQuery } from "@tanstack/react-query";
import { tacetClient } from "@/api/client";
import { queryKeys } from "@/lib/query";
import { Cloud, Cpu, HardDrive, Radio, SlidersHorizontal, Speaker, Waves } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { QobuzQuality, StreamMode, Track, ZoneSnapshot } from "@/api/types";
import { SignalBadge } from "@/components/ui/SignalBadge";
import { isInternetRadio } from "@/lib/internetRadio";
import { buildSignalPath, type SignalStageIcon } from "@/lib/signalPath";
import { cn } from "@/lib/utils";

const STAGE_ICONS: Record<SignalStageIcon, typeof Speaker> = {
  cloud: Cloud,
  hardDrive: HardDrive,
  cpu: Cpu,
  waves: Waves,
  radio: Radio,
  sliders: SlidersHorizontal,
  speaker: Speaker,
};

interface SignalPathPopoverProps {
  track: Track;
  zone: ZoneSnapshot | null;
  qualLabel: string;
  isBrowserActive: boolean;
  localOutput?: { deviceName?: string; exclusive?: boolean };
  streamMode?: StreamMode;
  qobuzMaxQuality?: QobuzQuality;
  variant?: "pill" | "led";
}

export function SignalPathPopover({
  track,
  zone,
  qualLabel,
  isBrowserActive,
  localOutput,
  streamMode,
  qobuzMaxQuality,
  variant = "pill",
}: SignalPathPopoverProps) {
  const [open, setOpen] = useState(false);
  const [pinned, setPinned] = useState(false);
  const [anchor, setAnchor] = useState<{ left: number; bottom: number } | null>(null);
  const closeTimer = useRef<number | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);

  const updateAnchor = () => {
    const el = rootRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const popWidth = Math.min(344, window.innerWidth - 24);
    setAnchor({
      left: Math.max(12, Math.min(r.left, window.innerWidth - popWidth - 12)),
      bottom: window.innerHeight - r.top + 10,
    });
  };

  const clearTimer = () => {
    if (closeTimer.current !== null) {
      window.clearTimeout(closeTimer.current);
      closeTimer.current = null;
    }
  };

  const handleEnter = () => {
    clearTimer();
    updateAnchor();
    setOpen(true);
  };

  const handleLeave = () => {
    if (pinned) return;
    clearTimer();
    closeTimer.current = window.setTimeout(() => setOpen(false), 140);
  };

  useEffect(() => {
    if (!open) return;
    updateAnchor();
    window.addEventListener("resize", updateAnchor);
    return () => window.removeEventListener("resize", updateAnchor);
  }, [open]);

  useEffect(() => {
    if (!pinned) return;
    const onDocDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        rootRef.current &&
        !rootRef.current.contains(target) &&
        (!popoverRef.current || !popoverRef.current.contains(target))
      ) {
        setPinned(false);
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setPinned(false);
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [pinned]);

  useEffect(() => () => clearTimer(), []);

  const isRadio = isInternetRadio(track);
  const live = zone?.state === "playing" || zone?.state === "buffering";
  const trace = open && live && isRadio ? zone.radioStreamTrace : undefined;
  const facts = useQuery({
    queryKey: queryKeys.radio.stream(trace),
    queryFn: trace ? ({ signal }) => tacetClient.getRadioStreamFacts(trace, { signal }) : skipToken,
    refetchInterval: trace ? 2000 : false,
    retry: false,
    staleTime: 0,
    gcTime: 0,
  });
  const { pathStatus, stages } = buildSignalPath({
    track,
    zone,
    isBrowserActive,
    localOutput,
    streamMode,
    qobuzMaxQuality,
    radioFacts: trace && facts.isSuccess && facts.isFetchedAfterMount ? facts.data : undefined,
  });

  return (
    <div
      ref={rootRef}
      className="relative inline-flex"
      onMouseEnter={handleEnter}
      onMouseLeave={handleLeave}
    >
      <button
        type="button"
        onClick={() => {
          const next = !pinned;
          setPinned(next);
          setOpen(next);
        }}
        aria-expanded={open}
        aria-label={`Show audio signal path (${pathStatus.label})`}
        className={cn(
          "inline-flex cursor-pointer items-center justify-center rounded-full focus:outline-none focus-visible:ring-1 focus-visible:ring-white/30",
          variant === "led" &&
            cn(
              "h-5 w-5 shrink-0 transition-colors hover:bg-white/[0.08]",
              open && "bg-white/[0.1]",
            ),
        )}
      >
        {variant === "led" ? (
          <span className={cn("h-2 w-2 rounded-full", pathStatus.dot)} />
        ) : (
          <SignalBadge
            provider={isRadio ? "radio" : track.provider || track.source}
            format={qualLabel}
            size="sm"
            showTitle={false}
            className={cn(
              "transition-colors hover:border-white/20 hover:bg-white/[0.09]",
              open && "border-white/20 bg-white/[0.09]",
            )}
          />
        )}
      </button>

      {open &&
        anchor &&
        createPortal(
          <div
            ref={popoverRef}
            role="dialog"
            aria-label="Signal path"
            onMouseEnter={handleEnter}
            onMouseLeave={handleLeave}
            style={{ left: anchor.left, bottom: anchor.bottom }}
            className="fixed z-50 w-[min(344px,calc(100vw-24px))] rounded-2xl border border-white/[0.11] bg-[#111115]/96 p-4 text-left shadow-[0_24px_60px_rgba(0,0,0,0.75)] backdrop-blur-2xl"
          >
            <div className="flex items-center justify-between gap-3 pb-3.5 border-b border-white/[0.07]">
              <span className="text-xs font-semibold tracking-tight text-white">Signal Path</span>
              <span
                className={cn(
                  "inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10.5px] font-medium whitespace-nowrap",
                  pathStatus.pill,
                )}
              >
                <span className={cn("h-1.5 w-1.5 rounded-full", pathStatus.dot)} />
                {pathStatus.label}
              </span>
            </div>

            <ol className="relative mt-4 space-y-3.5">
              {stages.length > 1 && (
                <span
                  aria-hidden="true"
                  className={cn(
                    "pointer-events-none absolute left-[15px] top-4 bottom-4 w-px bg-gradient-to-b",
                    pathStatus.spine,
                  )}
                />
              )}
              {stages.map((stage) => {
                const Icon = STAGE_ICONS[stage.icon];
                const sourceRate = isRadio && stage === stages[0];
                const iconColor =
                  stage.accent === "emerald"
                    ? "text-emerald-300 border-emerald-400/30 bg-[#111a17]"
                    : stage.accent === "sky"
                      ? "text-sky-300 border-sky-400/30 bg-[#101820]"
                      : stage.accent === "amber"
                        ? "text-amber-300 border-amber-400/30 bg-[#1c1710]"
                        : "text-foreground/75 border-white/[0.13] bg-[#18181d]";

                return (
                  <li key={stage.title} className="relative flex items-start gap-3">
                    <span
                      className={cn(
                        "relative z-10 flex h-8 w-8 shrink-0 items-center justify-center rounded-full border",
                        iconColor,
                      )}
                    >
                      <Icon className="h-3.5 w-3.5" />
                    </span>
                    <div className="min-w-0 flex-1 pt-0.5">
                      <div className="flex items-baseline justify-between gap-3">
                        <span className="truncate text-[12.5px] font-medium text-foreground leading-tight">
                          {stage.title}
                        </span>
                        {stage.meta && !sourceRate && (
                          <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground/80 whitespace-nowrap">
                            {stage.meta}
                          </span>
                        )}
                      </div>
                      <div className={cn("mt-0.5 font-mono text-[11px] text-muted-foreground leading-snug", isRadio ? "[overflow-wrap:anywhere]" : "truncate")}>
                        {stage.detail}
                      </div>
                      {sourceRate && stage.meta && (
                        <div className="mt-0.5 font-mono text-[10.5px] text-muted-foreground/80 break-words">{stage.meta}</div>
                      )}
                    </div>
                  </li>
                );
              })}
            </ol>
          </div>,
          document.body,
        )}
    </div>
  );
}
