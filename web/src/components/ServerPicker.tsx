import { AlertCircle, ChevronRight, Laptop, Loader2, Lock, RefreshCw, Wifi } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { desktop } from "@/lib/platform";
import {
  connectToServer,
  normalizeServerUrl,
  rememberedServer,
  rememberServer,
  rememberTailscaleServer,
} from "@/lib/serverConnection";
import {
  discoverDesktopServers,
  formatDiscoveryHint,
  mergeDiscoveredServers,
  type DiscoveredServer,
  type DiscoverySource,
  type DiscoverySummary,
} from "@/lib/serverDiscovery";
import { cn } from "@/lib/utils";

const NOISE_DATA_URI =
  "url(\"data:image/svg+xml,%3Csvg viewBox='0 0 200 200' xmlns='http://www.w3.org/2000/svg'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.85' numOctaves='2' stitchTiles='stitch'/%3E%3C/filter%3E%3Crect width='100%25' height='100%25' filter='url(%23n)' opacity='1'/%3E%3C/svg%3E\")";

/** Tacet vinyl-disc brand emblem matching web/public/favicon.svg. */
function isValidServerUrl(input: string): boolean {
  if (!input.trim()) return false;
  try {
    const normalized = normalizeServerUrl(input);
    return new URL(normalized).hostname.length > 0;
  } catch {
    return false;
  }
}

function TacetMark({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
    >
      <circle cx="12" cy="12" r="10" />
      <path d="M6 12c0-1.7.7-3.2 1.8-4.2" />
      <circle cx="12" cy="12" r="2" />
      <path d="M18 12c0 1.7-.7 3.2-1.8 4.2" />
    </svg>
  );
}

/** Tailscale's iconic 3×3 mesh dot mark. */
function TailscaleMark({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" className={className}>
      <circle cx="5.5" cy="5.5" r="2" opacity="0.32" />
      <circle cx="12" cy="5.5" r="2" opacity="0.32" />
      <circle cx="18.5" cy="5.5" r="2" opacity="0.32" />
      <circle cx="5.5" cy="12" r="2" />
      <circle cx="12" cy="12" r="2" />
      <circle cx="18.5" cy="12" r="2" />
      <circle cx="5.5" cy="18.5" r="2" opacity="0.32" />
      <circle cx="12" cy="18.5" r="2" />
      <circle cx="18.5" cy="18.5" r="2" opacity="0.32" />
    </svg>
  );
}

function sourcePresentation(source: DiscoverySource) {
  if (source === "local") {
    return {
      label: "This Machine",
      badgeClass: "border-emerald-400/20 bg-emerald-400/10 text-emerald-300",
      iconWrapClass: "bg-emerald-500/15 text-emerald-300 ring-1 ring-emerald-400/20",
    };
  }
  return {
    label: "Local Network",
    badgeClass: "border-sky-400/20 bg-sky-400/10 text-sky-200",
    iconWrapClass: "bg-sky-500/15 text-sky-300 ring-1 ring-sky-400/20",
  };
}

function UltraBlurCanvas() {
  return (
    <div aria-hidden="true" className="pointer-events-none fixed inset-0 overflow-hidden select-none">
      {/* Multi-stop UltraBlur atmospheric pigment mesh */}
      <div
        className="ultrablur-drift absolute -inset-[12%] opacity-100 will-change-transform"
        style={{
          backgroundImage: [
            "radial-gradient(ellipse 68% 58% at 14% 10%, rgba(30, 148, 174, 0.78) 0%, transparent 66%)",
            "radial-gradient(ellipse 64% 56% at 86% 16%, rgba(102, 72, 198, 0.76) 0%, transparent 68%)",
            "radial-gradient(ellipse 60% 55% at 22% 88%, rgba(28, 134, 118, 0.62) 0%, transparent 68%)",
            "radial-gradient(ellipse 66% 58% at 82% 84%, rgba(56, 86, 178, 0.66) 0%, transparent 70%)",
          ].join(", "),
        }}
      />
      <div
        className="ultrablur-drift-reverse absolute -inset-[10%] opacity-75 will-change-transform"
        style={{
          backgroundImage: [
            "radial-gradient(circle at 50% 35%, rgba(108, 134, 232, 0.34) 0%, transparent 55%)",
            "radial-gradient(circle at 66% 64%, rgba(38, 168, 148, 0.28) 0%, transparent 52%)",
          ].join(", "),
        }}
      />

      {/* Obsidian scrim + radial vignette for crisp typography contrast */}
      <div className="absolute inset-0 bg-gradient-to-b from-black/15 via-[#09090b]/44 to-[#09090b]/78" />
      <div className="absolute inset-0 bg-[radial-gradient(ellipse_at_center,transparent_0%,rgba(9,9,11,0.36)_72%,rgba(9,9,11,0.72)_100%)]" />

      {/* Anti-banding film grain */}
      <div
        className="absolute inset-0 opacity-[0.035] mix-blend-overlay"
        style={{ backgroundImage: NOISE_DATA_URI, backgroundRepeat: "repeat" }}
      />
    </div>
  );
}

export interface ServerPickerProps {
  onConnect: (selection: Awaited<ReturnType<typeof connectToServer>>) => void;
  /** Override desktop discovery runner (primarily for testing). */
  discoverServers?: typeof discoverDesktopServers;
  /** Override whether auto-discovery UI is enabled (defaults to desktop runtime). */
  discoveryEnabled?: boolean;
}

export function ServerPicker({
  onConnect,
  discoverServers = discoverDesktopServers,
  discoveryEnabled = desktop,
}: ServerPickerProps) {
  const [url, setUrl] = useState(rememberedServer);
  const [attempt, setAttempt] = useState<string | null>(url || null);
  const [error, setError] = useState("");
  const [servers, setServers] = useState<DiscoveredServer[]>([]);
  const [scanning, setScanning] = useState(discoveryEnabled);
  const [summary, setSummary] = useState<DiscoverySummary | null>(null);
  const [discoveryError, setDiscoveryError] = useState<string | null>(null);
  const [scanNonce, setScanNonce] = useState(0);
  const onConnectRef = useRef(onConnect);
  onConnectRef.current = onConnect;

  // Trigger connection when a discovered server card or manual form is submitted.
  useEffect(() => {
    if (attempt === null) return;
    const controller = new AbortController();
    void connectToServer(attempt, controller.signal)
      .then((selection) => {
        if (controller.signal.aborted) return;
        rememberServer(selection.baseUrl, selection.serverId);
        rememberTailscaleServer(selection.tailscaleUrl);
        onConnectRef.current(selection);
      })
      .catch((err: unknown) => {
        if (controller.signal.aborted) return;
        setError(err instanceof Error ? err.message : "Connection failed.");
        setAttempt(null);
      });
    return () => controller.abort();
  }, [attempt]);

  // Auto-discover local, LAN (mDNS), and Tailscale Tacet servers on desktop.
  useEffect(() => {
    if (!discoveryEnabled) return;
    const controller = new AbortController();
    setScanning(true);
    setDiscoveryError(null);

    void discoverServers({
      signal: controller.signal,
      onServerFound: (found) => {
        if (controller.signal.aborted) return;
        setServers((prev) => mergeDiscoveredServers(prev, [found]));
      },
    })
      .then((result) => {
        if (controller.signal.aborted) return;
        setSummary(result);
        setServers(result.servers);
      })
      .catch((err: unknown) => {
        if (controller.signal.aborted) return;
        setDiscoveryError(err instanceof Error ? err.message : "Could not scan for servers.");
      })
      .finally(() => {
        if (!controller.signal.aborted) {
          setScanning(false);
        }
      });

    return () => controller.abort();
  }, [discoveryEnabled, discoverServers, scanNonce]);

  const handleSelectServer = useCallback((serverUrl: string) => {
    setError("");
    setUrl(serverUrl);
    setAttempt(serverUrl);
  }, []);

  const handleRescan = useCallback(() => {
    setError("");
    setDiscoveryError(null);
    setSummary(null);
    setScanNonce((n) => n + 1);
  }, []);

  const connecting = attempt !== null;
  const hasValidManualUrl = isValidServerUrl(url);

  return (
    <main className="relative flex min-h-full items-center justify-center px-5 pt-14 pb-10">
      <UltraBlurCanvas />

      <div className="relative z-10 w-full max-w-[440px]">
        <section
          aria-label="Connect to Tacet server"
          className="rounded-3xl border border-white/[0.1] bg-[#101015]/74 p-7 shadow-[0_28px_90px_-16px_rgba(0,0,0,0.8)] ring-1 ring-inset ring-white/[0.05] backdrop-blur-2xl sm:p-8"
        >
          {/* Brand header */}
          <div className="flex flex-col items-center text-center">
            <div className="mb-4 flex h-12 w-12 items-center justify-center rounded-2xl border border-white/15 bg-gradient-to-b from-white/[0.14] to-white/[0.04] text-white shadow-[0_10px_30px_-8px_rgba(0,0,0,0.7)]">
              <TacetMark className="h-6 w-6" />
            </div>
            <h1 className="text-[22px] font-semibold tracking-tight text-white">Connect to Tacet</h1>
            <p className="mt-1.5 max-w-[32ch] text-sm leading-relaxed text-white/60">
              {discoveryEnabled
                ? "Pick a server on your network, or enter an address below."
                : "Enter the address you use to open your music server in a browser."}
            </p>
          </div>

          {/* Auto-discovered servers */}
          {discoveryEnabled && (
            <div className="mt-6">
              <div className="mb-2.5 flex items-center justify-between">
                <div
                  aria-live="polite"
                  className="flex items-center gap-2 text-xs font-medium text-white/65"
                >
                  {scanning ? (
                    <>
                      <span className="relative flex h-2 w-2">
                        <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-75 motion-reduce:animate-none" />
                        <span className="relative inline-flex h-2 w-2 rounded-full bg-emerald-400" />
                      </span>
                      <span>Scanning local network…</span>
                    </>
                  ) : (
                    <span>
                      {servers.length > 0
                        ? servers.length === 1
                          ? "1 server found"
                          : `${servers.length} servers found`
                        : "Available servers"}
                    </span>
                  )}
                </div>

                <button
                  type="button"
                  onClick={handleRescan}
                  disabled={scanning || connecting}
                  className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-2 py-1 text-xs font-medium text-white/60 transition-colors hover:bg-white/[0.08] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30 disabled:cursor-not-allowed disabled:opacity-45"
                >
                  <RefreshCw className={cn("h-3 w-3", scanning && "animate-spin")} />
                  <span>Rescan</span>
                </button>
              </div>

              {servers.length > 0 ? (
                <ul className="space-y-2" aria-label="Discovered Tacet servers">
                  {servers.map((srv) => {
                    const style = sourcePresentation(srv.source);
                    const isConnectingThis = attempt === srv.url;

                    return (
                      <li key={srv.url}>
                        <button
                          type="button"
                          disabled={connecting}
                          onClick={() => handleSelectServer(srv.url)}
                          className={cn(
                            "group flex w-full cursor-pointer items-center gap-3.5 rounded-2xl border px-3.5 py-3 text-left transition-all duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30 disabled:cursor-not-allowed disabled:opacity-60",
                            isConnectingThis
                              ? "border-white/25 bg-white/[0.11]"
                              : "border-white/[0.08] bg-white/[0.04] hover:border-white/[0.18] hover:bg-white/[0.085]",
                          )}
                        >
                          <div
                            className={cn(
                              "flex h-9 w-9 shrink-0 items-center justify-center rounded-xl",
                              style.iconWrapClass,
                            )}
                          >
                            {srv.source === "local" ? (
                              <Laptop className="h-4 w-4" />
                            ) : (
                              <Wifi className="h-4 w-4" />
                            )}
                          </div>

                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-sm font-medium text-white">{srv.name}</span>
                              <span
                                className={cn(
                                  "inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium",
                                  style.badgeClass,
                                )}
                              >
                                {srv.tls && <Lock className="h-2.5 w-2.5" />}
                                {style.label}
                              </span>
                              {srv.tailscaleUrl && (
                                <span
                                  title={`Tailscale fallback: ${srv.tailscaleUrl}`}
                                  className="inline-flex shrink-0 items-center gap-1 rounded-full border border-indigo-400/25 bg-indigo-400/12 px-2 py-0.5 text-[10px] font-medium text-indigo-200"
                                >
                                  <TailscaleMark className="h-2.5 w-2.5" />
                                  Tailscale
                                </span>
                              )}
                            </div>
                            <div className="mt-0.5 flex items-center gap-1.5 text-xs text-white/50">
                              <span className="min-w-0 truncate font-mono">{srv.host}</span>
                              {srv.version && (
                                <span className="max-w-[7rem] shrink-0 truncate text-white/35">
                                  · v{srv.version}
                                </span>
                              )}
                            </div>
                          </div>

                          <div className="shrink-0 text-white/40 transition-transform duration-150 group-hover:translate-x-0.5 group-hover:text-white/80">
                            {isConnectingThis ? (
                              <Loader2 className="h-4 w-4 animate-spin text-white" />
                            ) : (
                              <ChevronRight className="h-4 w-4" />
                            )}
                          </div>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              ) : scanning ? (
                <div className="space-y-2" aria-busy="true">
                  <div className="flex items-center gap-3.5 rounded-2xl border border-white/[0.06] bg-white/[0.03] px-3.5 py-3">
                    <div className="h-9 w-9 shrink-0 animate-pulse rounded-xl bg-white/[0.07]" />
                    <div className="flex-1 space-y-2">
                      <div className="h-3.5 w-28 animate-pulse rounded bg-white/[0.09]" />
                      <div className="h-2.5 w-40 animate-pulse rounded bg-white/[0.05]" />
                    </div>
                  </div>
                  <div className="flex items-center gap-3.5 rounded-2xl border border-white/[0.05] bg-white/[0.02] px-3.5 py-3 opacity-70">
                    <div className="h-9 w-9 shrink-0 animate-pulse rounded-xl bg-white/[0.06]" />
                    <div className="flex-1 space-y-2">
                      <div className="h-3.5 w-24 animate-pulse rounded bg-white/[0.07]" />
                      <div className="h-2.5 w-32 animate-pulse rounded bg-white/[0.04]" />
                    </div>
                  </div>
                </div>
              ) : !discoveryError ? (
                <div className="rounded-2xl border border-dashed border-white/[0.1] bg-white/[0.02] px-4 py-3.5 text-center">
                  <p className="text-xs font-medium text-white/65">No servers found automatically</p>
                  <p className="mt-1 text-[11px] text-white/40">{formatDiscoveryHint(summary)}</p>
                </div>
              ) : null}

              {discoveryError && (
                <div
                  role="status"
                  className={cn(
                    "rounded-2xl border border-amber-400/20 bg-amber-400/[0.06] px-4 py-3 text-center",
                    servers.length > 0 && "mt-2.5",
                  )}
                >
                  <p className="text-xs font-medium text-amber-200">Automatic discovery failed</p>
                  <p className="mt-1 text-[11px] text-amber-200/70">{discoveryError}</p>
                </div>
              )}

              {/* Sign-up-style divider */}
              <div className="my-5 flex items-center gap-3">
                <div className="h-px flex-1 bg-white/[0.08]" />
                <span className="text-[11px] font-medium tracking-wider text-white/40 uppercase">
                  or enter address
                </span>
                <div className="h-px flex-1 bg-white/[0.08]" />
              </div>
            </div>
          )}

          {/* Manual URL connection form */}
          <form
            className={cn("space-y-3.5", !discoveryEnabled && "mt-6")}
            onSubmit={(event) => {
              event.preventDefault();
              setError("");
              setAttempt(url);
            }}
          >
            <label className="flex flex-col gap-2 text-xs font-medium text-white/70">
              <span>Server URL</span>
              <Input
                type="url"
                required
                placeholder="http://nas.local:4320"
                value={url}
                disabled={connecting}
                onChange={(event) => setUrl(event.target.value)}
                className="h-11 rounded-xl border-white/[0.11] bg-black/35 px-3.5 text-sm text-white placeholder:text-white/30 focus-visible:border-white/30 focus-visible:ring-white/20"
              />
            </label>

            {error && (
              <div
                role="alert"
                className="flex items-start gap-2.5 rounded-xl border border-rose-500/25 bg-rose-500/10 px-3.5 py-2.5 text-xs leading-relaxed text-rose-200"
              >
                <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-300" />
                <div className="space-y-1">
                  <p className="font-medium text-rose-100">{error}</p>
                  <p className="text-rose-200/80">Check that the server address opens in your browser.</p>
                  {desktop && !import.meta.env.DEV ? (
                    <p className="text-rose-200/75">
                      Older servers may need an update to accept desktop connections.
                    </p>
                  ) : (
                    <p className="text-rose-200/75">
                      For a separately hosted client, set the server’s{" "}
                      <code className="rounded bg-black/30 px-1 py-0.5 font-mono text-[11px]">
                        TACET_CORS_ORIGIN
                      </code>{" "}
                      to{" "}
                      <code className="rounded bg-black/30 px-1 py-0.5 font-mono text-[11px]">
                        {window.location.origin}
                      </code>
                      .
                    </p>
                  )}
                </div>
              </div>
            )}

            <Button
              type="submit"
              disabled={connecting || !hasValidManualUrl}
              className={cn(
                "h-11 w-full rounded-xl text-sm font-medium transition-colors duration-150",
                hasValidManualUrl
                  ? "bg-white text-zinc-950 shadow-sm hover:bg-white/90"
                  : "border border-white/[0.09] bg-white/[0.05] text-white/45 shadow-none hover:bg-white/[0.05] disabled:opacity-100",
              )}
            >
              {connecting ? (
                <>
                  <Loader2 className="h-4 w-4 animate-spin" />
                  <span>Connecting…</span>
                </>
              ) : (
                "Connect"
              )}
            </Button>
          </form>
        </section>
      </div>
    </main>
  );
}
