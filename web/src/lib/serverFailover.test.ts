import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createServerFailoverController } from "./serverFailover";

const PRIMARY = "http://192.168.1.42:4320";
const TAILSCALE = "http://kamek.tail94dbe.ts.net:4320";

describe("createServerFailoverController", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("keeps the verified identity through conflicting probes and subsequent switches", async () => {
    const probeReachable = vi.fn()
      .mockResolvedValueOnce({ url: TAILSCALE, serverId: "other" })
      .mockResolvedValueOnce({ url: TAILSCALE, serverId: "srv-1" })
      .mockResolvedValueOnce({ url: PRIMARY, serverId: "other" });
    const onSwitchUrl = vi.fn();
    const ctrl = createServerFailoverController({
      primaryUrl: PRIMARY,
      tailscaleUrl: TAILSCALE,
      initialActiveUrl: PRIMARY,
      knownServerId: "srv-1",
      onSwitchUrl,
      probeReachable,
      isHidden: () => false,
    });
    ctrl.setConnection("reconnecting");
    await vi.advanceTimersByTimeAsync(1500);
    expect(onSwitchUrl).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1500);
    expect(onSwitchUrl).toHaveBeenCalledWith(TAILSCALE);
    ctrl.notifyNetworkWake();
    await vi.advanceTimersByTimeAsync(0);
    expect(onSwitchUrl).toHaveBeenCalledTimes(1);
    expect(probeReachable.mock.calls.map(call => call[2].knownServerId)).toEqual(["srv-1", "srv-1", "srv-1"]);
    ctrl.stop();
  });

  it("ignores transient reconnecting blips shorter than the debounce window", async () => {
    const probeReachable = vi.fn(async () => ({ url: TAILSCALE, serverId: "srv-1" }));
    const onSwitchUrl = vi.fn();

    const ctrl = createServerFailoverController({
      knownServerId: "srv-1",
      primaryUrl: PRIMARY,
      tailscaleUrl: TAILSCALE,
      initialActiveUrl: PRIMARY,
      onSwitchUrl,
      probeReachable,
      isHidden: () => false,
    });

    ctrl.setConnection("live");
    ctrl.setConnection("reconnecting");
    await vi.advanceTimersByTimeAsync(1000);
    ctrl.setConnection("live");
    await vi.advanceTimersByTimeAsync(5000);

    expect(probeReachable).not.toHaveBeenCalled();
    expect(onSwitchUrl).not.toHaveBeenCalled();
    ctrl.stop();
  });

  it("switches from LAN to Tailscale after sustained disconnect", async () => {
    const probeReachable = vi.fn(async () => ({ url: TAILSCALE, serverId: "srv-1" }));
    const onSwitchUrl = vi.fn();

    const ctrl = createServerFailoverController({
      knownServerId: "srv-1",
      primaryUrl: PRIMARY,
      tailscaleUrl: TAILSCALE,
      initialActiveUrl: PRIMARY,
      onSwitchUrl,
      probeReachable,
      isHidden: () => false,
    });

    ctrl.setConnection("live");
    ctrl.setConnection("reconnecting");
    await vi.advanceTimersByTimeAsync(1500);

    expect(probeReachable).toHaveBeenCalledTimes(1);
    expect(onSwitchUrl).toHaveBeenCalledWith(TAILSCALE);
    ctrl.stop();
  });

  it("retries with backoff after sleep/wake until Tailscale comes up", async () => {
    const probeReachable = vi
      .fn()
      .mockResolvedValueOnce({ url: null, serverId: null })
      .mockResolvedValueOnce({ url: null, serverId: null })
      .mockResolvedValueOnce({ url: TAILSCALE, serverId: "srv-1" });
    const onSwitchUrl = vi.fn();

    const ctrl = createServerFailoverController({
      knownServerId: "srv-1",
      primaryUrl: PRIMARY,
      tailscaleUrl: TAILSCALE,
      initialActiveUrl: PRIMARY,
      onSwitchUrl,
      probeReachable,
      isHidden: () => false,
    });

    ctrl.setConnection("reconnecting");
    // 1.5s debounce -> attempt 1 (fails) -> 1.5s backoff -> attempt 2 (fails) -> 3s backoff -> attempt 3 (succeeds)
    await vi.advanceTimersByTimeAsync(1500);
    expect(probeReachable).toHaveBeenCalledTimes(1);
    expect(onSwitchUrl).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(1500);
    expect(probeReachable).toHaveBeenCalledTimes(2);
    expect(onSwitchUrl).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(3000);
    expect(probeReachable).toHaveBeenCalledTimes(3);
    expect(onSwitchUrl).toHaveBeenCalledWith(TAILSCALE);
    ctrl.stop();
  });

  it("detects half-open socket on wake when live and fails over immediately", async () => {
    let clock = 20_000;
    const checkHealth = vi.fn(async () => false);
    const probeReachable = vi.fn(async () => ({ url: TAILSCALE, serverId: "srv-1" }));
    const onSwitchUrl = vi.fn();

    const ctrl = createServerFailoverController({
      knownServerId: "srv-1",
      primaryUrl: PRIMARY,
      tailscaleUrl: TAILSCALE,
      initialActiveUrl: PRIMARY,
      onSwitchUrl,
      checkHealth,
      probeReachable,
      now: () => clock,
      isHidden: () => false,
    });

    ctrl.setConnection("live");
    ctrl.notifyNetworkWake();
    await Promise.resolve();
    await Promise.resolve();

    expect(checkHealth).toHaveBeenCalledWith(PRIMARY, expect.any(AbortSignal));
    expect(probeReachable).toHaveBeenCalledTimes(1);
    expect(onSwitchUrl).toHaveBeenCalledWith(TAILSCALE);
    clock += 1000;
    ctrl.stop();
  });

  it("only fails back from Tailscale to LAN on wake when playback is idle", async () => {
    let clock = 60_000;
    const checkHealth = vi.fn(async () => true);
    const probeReachable = vi.fn(async () => ({ url: PRIMARY, serverId: "srv-1" }));
    const onSwitchUrl = vi.fn();

    const ctrl = createServerFailoverController({
      knownServerId: "srv-1",
      primaryUrl: PRIMARY,
      tailscaleUrl: TAILSCALE,
      initialActiveUrl: TAILSCALE,
      onSwitchUrl,
      checkHealth,
      probeReachable,
      now: () => clock,
      isHidden: () => false,
    });

    ctrl.setConnection("live");
    ctrl.setPlaybackActive(true);
    ctrl.notifyNetworkWake();
    await Promise.resolve();
    await Promise.resolve();

    expect(checkHealth).toHaveBeenCalledTimes(1);
    expect(probeReachable).not.toHaveBeenCalled();
    expect(onSwitchUrl).not.toHaveBeenCalled();

    // Once playback stops and cooldown elapses, wake fails back to LAN.
    ctrl.setPlaybackActive(false);
    clock += 50_000;
    ctrl.notifyNetworkWake();
    await Promise.resolve();
    await Promise.resolve();

    expect(probeReachable).toHaveBeenCalledTimes(1);
    expect(onSwitchUrl).toHaveBeenCalledWith(PRIMARY);
    ctrl.stop();
  });

  it("aborts in-flight probes and never switches after stop()", async () => {
    let capturedSignal: AbortSignal | undefined;
    let resolveProbe!: (v: { url: string | null; serverId: string | null }) => void;
    const probeReachable = vi.fn(
      (_p: string, _t: string, opts: { signal: AbortSignal }) =>
        new Promise<{ url: string | null; serverId: string | null }>((resolve) => {
          capturedSignal = opts.signal;
          resolveProbe = resolve;
        }),
    );
    const onSwitchUrl = vi.fn();

    const ctrl = createServerFailoverController({
      knownServerId: "srv-1",
      primaryUrl: PRIMARY,
      tailscaleUrl: TAILSCALE,
      initialActiveUrl: PRIMARY,
      onSwitchUrl,
      probeReachable,
      isHidden: () => false,
    });

    ctrl.setConnection("reconnecting");
    await vi.advanceTimersByTimeAsync(1500);
    expect(probeReachable).toHaveBeenCalledTimes(1);

    ctrl.stop();
    expect(capturedSignal?.aborted).toBe(true);

    resolveProbe({ url: TAILSCALE, serverId: "srv-1" });
    await Promise.resolve();
    expect(onSwitchUrl).not.toHaveBeenCalled();
  });
});
