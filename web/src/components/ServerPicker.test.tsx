// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DiscoveredServer, DiscoverySummary } from "@/lib/serverDiscovery";
import { ServerPicker } from "./ServerPicker";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const render = (node: ReactNode) => act(() => root.render(node));

describe("ServerPicker", () => {
  it("renders auto-discovered LAN and Tailscale servers and connects on click", async () => {
    const lanServer: DiscoveredServer = {
      url: "http://192.168.1.42:4320",
      name: "living-room-nas",
      host: "192.168.1.42:4320",
      version: "0.11.0",
      source: "lan",
      tls: false,
      localLibrary: true,
      qobuz: true,
    };
    const tsServer: DiscoveredServer = {
      url: "https://music-nas.tail123.ts.net",
      name: "music-nas",
      host: "music-nas.tail123.ts.net",
      version: "0.11.0",
      source: "tailscale",
      tls: true,
      localLibrary: true,
      qobuz: false,
    };

    const discoverServers = vi.fn(async ({ onServerFound }: { onServerFound?: (s: DiscoveredServer) => void } = {}) => {
      onServerFound?.(lanServer);
      onServerFound?.(tsServer);
      return {
        scanId: 1,
        servers: [lanServer, tsServer],
        mdnsStatus: "ok",
        tailscaleStatus: "scanned",
        tailscalePeersChecked: 3,
      } satisfies DiscoverySummary;
    });

    const fetchMock = vi.fn(async () =>
      new Response(
        JSON.stringify({
          name: "tacet",
          version: "0.11.0",
          apiVersion: 1,
          capabilities: { localLibrary: true, qobuz: false, gena: false },
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );
    vi.stubGlobal("fetch", fetchMock);

    const onConnect = vi.fn();
    await render(
      <ServerPicker onConnect={onConnect} discoveryEnabled discoverServers={discoverServers} />,
    );
    await act(flush);

    expect(container.textContent).toContain("living-room-nas");
    expect(container.textContent).toContain("Local Network");
    expect(container.textContent).toContain("music-nas");
    expect(container.textContent).toContain("Tailscale");

    const buttons = Array.from(container.querySelectorAll<HTMLButtonElement>("ul button"));
    const tsButton = buttons.find((b) => b.textContent?.includes("music-nas"));
    expect(tsButton).toBeDefined();

    await act(async () => {
      tsButton!.click();
      await flush();
    });

    expect(onConnect).toHaveBeenCalledTimes(1);
    expect(localStorage.getItem("tacet.serverUrl")).toBe("https://music-nas.tail123.ts.net");
  });

  it("shows empty discovery hint and allows rescanning", async () => {
    const discoverServers = vi.fn(async () => ({
      scanId: 1,
      servers: [],
      mdnsStatus: "ok",
      tailscaleStatus: "stopped",
      tailscalePeersChecked: 0,
    } satisfies DiscoverySummary));

    await render(
      <ServerPicker onConnect={vi.fn()} discoveryEnabled discoverServers={discoverServers} />,
    );
    await act(flush);

    expect(container.textContent).toContain("No servers found automatically");
    expect(container.textContent).toContain("Checked local network · Tailscale paused.");
    expect(discoverServers).toHaveBeenCalledTimes(1);

    const rescanBtn = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.includes("Rescan"),
    );
    expect(rescanBtn).toBeDefined();

    await act(async () => {
      rescanBtn!.click();
      await flush();
    });

    expect(discoverServers).toHaveBeenCalledTimes(2);
  });

  it("surfaces discovery errors clearly instead of silently showing an empty scan", async () => {
    const discoverServers = vi.fn(async () => {
      throw new Error("mDNS socket unavailable");
    });

    await render(
      <ServerPicker onConnect={vi.fn()} discoveryEnabled discoverServers={discoverServers} />,
    );
    await act(flush);

    expect(container.textContent).toContain("Automatic discovery failed");
    expect(container.textContent).toContain("mDNS socket unavailable");
  });

  it("still shows a discovery error banner when a rescan fails with existing servers listed", async () => {
    const existingServer: DiscoveredServer = {
      url: "http://192.168.1.42:4320",
      name: "music-nas",
      host: "192.168.1.42:4320",
      version: "0.11.0",
      source: "lan",
      tls: false,
      localLibrary: true,
      qobuz: false,
    };
    const discoverServers = vi
      .fn()
      .mockResolvedValueOnce({
        scanId: 1,
        servers: [existingServer],
        mdnsStatus: "ok",
        tailscaleStatus: "unavailable",
        tailscalePeersChecked: 0,
      } satisfies DiscoverySummary)
      .mockRejectedValueOnce(new Error("Network interface changed"));

    await render(
      <ServerPicker onConnect={vi.fn()} discoveryEnabled discoverServers={discoverServers} />,
    );
    await act(flush);
    expect(container.textContent).toContain("music-nas");

    const rescanBtn = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.includes("Rescan"),
    );
    await act(async () => {
      rescanBtn!.click();
      await flush();
    });

    expect(container.textContent).toContain("music-nas");
    expect(container.textContent).toContain("Automatic discovery failed");
    expect(container.textContent).toContain("Network interface changed");
  });

  it("keeps the manual Connect button muted and disabled until a valid server URL is entered", async () => {
    const discoverServers = vi.fn(async () => ({
      scanId: 1,
      servers: [],
      mdnsStatus: "ok",
      tailscaleStatus: "unavailable",
      tailscalePeersChecked: 0,
    } satisfies DiscoverySummary));

    await render(
      <ServerPicker onConnect={vi.fn()} discoveryEnabled discoverServers={discoverServers} />,
    );
    await act(flush);

    const input = container.querySelector<HTMLInputElement>('input[type="url"]')!;
    const submitBtn = container.querySelector<HTMLButtonElement>('button[type="submit"]')!;
    expect(submitBtn.disabled).toBe(true);
    expect(submitBtn.className).not.toContain("bg-white ");

    const setInputValue = (value: string) => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setter?.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    };

    await act(async () => {
      setInputValue("not-a-url");
    });
    expect(submitBtn.disabled).toBe(true);

    await act(async () => {
      setInputValue("http://nas.local:4320");
    });
    expect(submitBtn.disabled).toBe(false);
    expect(submitBtn.className).toContain("bg-white");
  });
});
