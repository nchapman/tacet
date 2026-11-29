import { afterEach, describe, expect, it, vi } from "vitest";
import {
  bakedServer,
  connectToServer,
  initialServer,
  normalizeServerUrl,
  normalizeTailscaleUrl,
  rememberServer,
  rememberTailscaleServer,
  resolveReachableServer,
} from "./serverConnection";

afterEach(() => vi.unstubAllGlobals());

describe("React server selection", () => {
  it("uses relative URLs for hosted builds and prompts only for an unconfigured standalone build", () => {
    expect(bakedServer("production")).toBe("");
    expect(bakedServer("development")).toBe("");
    expect(bakedServer("standalone")).toBeNull();
    expect(bakedServer("standalone", " https://music.example/tacet/ ")).toBe("https://music.example/tacet");
  });

  it.each(["", "not a url", "file:///tmp", "ftp://music/", "https://user:pass@music", "http://nas/?token=x", "https://nas/#frag"])("rejects invalid server address %j", (url) => {
    expect(() => normalizeServerUrl(url)).toThrow();
  });

  it("probes the chosen server and resolves subsequent media against the same address", async () => {
    const fetch = vi.fn().mockResolvedValue(Response.json({ name: "tacet", apiVersion: 1 }));
    vi.stubGlobal("fetch", fetch);
    const { client } = await connectToServer("http://nas.local:4320/", new AbortController().signal);
    expect(fetch.mock.calls[0][0]).toBe("http://nas.local:4320/api/v1/info");
    expect(client.resolveUrl("/media/art/cover")).toBe("http://nas.local:4320/media/art/cover");
  });

  it.each([{ name: "other", apiVersion: 1 }, { name: "tacet", apiVersion: 2 }])("rejects unrelated or incompatible endpoints", async (info) => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json(info)));
    await expect(connectToServer("http://nas", new AbortController().signal)).rejects.toThrow("compatible Tacet server");
  });

  it("boots directly from a valid remembered server in standalone mode and clears corrupt entries", () => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => { store.set(k, v); },
      removeItem: (k: string) => { store.delete(k); },
    });

    expect(initialServer("standalone")).toBeNull();

    rememberServer("http://nas.local:4320/");
    expect(initialServer("standalone")).toEqual({
      baseUrl: "http://nas.local:4320",
      tailscaleUrl: null,
      remembered: true,
    });
    rememberTailscaleServer("https://nas.tail94dbe.ts.net/");
    expect(initialServer("standalone")).toEqual({
      baseUrl: "http://nas.local:4320",
      tailscaleUrl: "https://nas.tail94dbe.ts.net",
      remembered: true,
    });
    expect(initialServer("standalone", "https://music.example")).toEqual({
      baseUrl: "https://music.example",
      tailscaleUrl: null,
      remembered: false,
    });

    localStorage.setItem("tacet.serverUrl", "not a url");
    expect(initialServer("standalone")).toBeNull();
    expect(localStorage.getItem("tacet.serverUrl")).toBeNull();
    expect(localStorage.getItem("tacet.tailscaleUrl")).toBeNull();
  });

  it("validates Tailscale fallback URLs and prefers local before falling back to Tailscale", async () => {
    expect(normalizeTailscaleUrl("https://kamek.tail94dbe.ts.net/")).toBe("https://kamek.tail94dbe.ts.net");
    expect(normalizeTailscaleUrl("http://100.88.10.5:4320/")).toBe("http://100.88.10.5:4320");
    expect(normalizeTailscaleUrl("https://evil.example.com")).toBeNull();
    expect(normalizeTailscaleUrl("https://kamek.tail94dbe.ts.net/extra")).toBeNull();

    // Primary reachable -> stays on local/LAN
    const fetchLocalOk = vi.fn().mockResolvedValue(Response.json({ name: "tacet", apiVersion: 1 }));
    vi.stubGlobal("fetch", fetchLocalOk);
    expect(
      await resolveReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toBe("http://192.168.1.42:4320");
    expect(fetchLocalOk).toHaveBeenCalledTimes(1);

    // Primary unreachable -> falls back to Tailscale
    const fetchFallback = vi
      .fn()
      .mockRejectedValueOnce(new Error("timeout"))
      .mockResolvedValueOnce(Response.json({ name: "tacet", apiVersion: 1 }));
    vi.stubGlobal("fetch", fetchFallback);
    expect(
      await resolveReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toBe("http://kamek.tail94dbe.ts.net:4320");
    expect(fetchFallback).toHaveBeenCalledTimes(2);

    // Primary returns an unrelated service on a different LAN -> falls back to Tailscale
    const fetchForeignLan = vi
      .fn()
      .mockResolvedValueOnce(Response.json({ name: "other-app", apiVersion: 1 }))
      .mockResolvedValueOnce(Response.json({ name: "tacet", apiVersion: 1 }));
    vi.stubGlobal("fetch", fetchForeignLan);
    expect(
      await resolveReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toBe("http://kamek.tail94dbe.ts.net:4320");

    // Both unreachable -> boots against primary so the app shows its reconnecting UI
    const fetchBothFail = vi.fn().mockRejectedValue(new Error("offline"));
    vi.stubGlobal("fetch", fetchBothFail);
    expect(
      await resolveReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toBe("http://192.168.1.42:4320");

    // Aborted signal -> rethrows instead of issuing a second probe
    const controller = new AbortController();
    controller.abort();
    const fetchAborted = vi.fn().mockRejectedValue(new DOMException("Aborted", "AbortError"));
    vi.stubGlobal("fetch", fetchAborted);
    await expect(
      resolveReachableServer(
        "http://192.168.1.42:4320",
        "http://kamek.tail94dbe.ts.net:4320",
        controller.signal,
      ),
    ).rejects.toThrow();
    expect(fetchAborted).toHaveBeenCalledTimes(1);
  });
});
