import { TacetClient } from "../api/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  accountScope,
  verifyServerScope,
  bakedServer,
  canonicalServerKey,
  connectToServer,
  initialServer,
  normalizeServerUrl,
  normalizeTailscaleUrl,
  probeReachableServer,
  rememberServer,
  rememberTailscaleServer,
  resolveReachableServer,
} from "./serverConnection";

afterEach(() => vi.unstubAllGlobals());

describe("React server selection", () => {
  it("also scopes a disconnected provider by its epoch when reported", () => {
    const status = { configured: false, authenticated: false, cacheEpoch: "", maxFormatId: 27, maxQuality: "flac_24_192" as const };
    expect(accountScope(status)).not.toBeNull();
    expect(accountScope({ ...status, cacheEpoch: "a" })).not.toBe(accountScope({ ...status, cacheEpoch: "b" }));
  });

  it("checks compatibility before status and requires a configured epoch", async () => {
    const info = { name: "tacet", apiVersion: 2, contractRevision: 2, serverId: "nas" };
    const status = { configured: true, authenticated: true, cacheEpoch: "a" };
    const fetch = vi.fn().mockResolvedValueOnce(Response.json({ ...info, contractRevision: 3 }));
    vi.stubGlobal("fetch", fetch);
    const client = new TacetClient();
    await expect(verifyServerScope(client)).rejects.toThrow("compatible");
    expect(fetch).toHaveBeenCalledTimes(1);
    for (const serverId of [undefined, "", " "]) {
      fetch.mockResolvedValueOnce(Response.json({ ...info, serverId }));
      await expect(verifyServerScope(client)).rejects.toThrow("identity");
    }
    for (const cacheEpoch of [undefined, " ", 1]) {
      fetch.mockResolvedValueOnce(Response.json(info)).mockResolvedValueOnce(Response.json({ ...status, cacheEpoch }));
      await expect(verifyServerScope(client)).rejects.toThrow("epoch");
    }
    const scope = async (serverId: string, cacheEpoch: string) => {
      fetch.mockResolvedValueOnce(Response.json({ ...info, serverId })).mockResolvedValueOnce(Response.json({ ...status, cacheEpoch }));
      return (await verifyServerScope(client)).buster;
    };
    const buster = await scope("nas", "a");
    expect(await scope("nas", "a")).toBe(buster);
    expect(await scope("nas", "b")).not.toBe(buster);
    expect(await scope("other", "a")).not.toBe(buster);
  });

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
    const fetch = vi.fn().mockResolvedValue(Response.json({ name: "tacet", apiVersion: 2, contractRevision: 2, serverId: "nas" }));
    vi.stubGlobal("fetch", fetch);
    const { client } = await connectToServer("http://nas.local:4320/", new AbortController().signal);
    expect(fetch.mock.calls[0][0]).toBe("http://nas.local:4320/api/v2/info");
    expect(client.resolveUrl("/media/art/cover")).toBe("http://nas.local:4320/media/art/cover");
  });

  it.each([1, 3, undefined].map(contractRevision => ({ name: "tacet", apiVersion: 2, contractRevision })))("rejects contract revision %j", async info => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json(info)));
    await expect(connectToServer("http://nas", new AbortController().signal)).rejects.toThrow("compatible Tacet server");
  });

  it.each([{ name: "other", apiVersion: 2, contractRevision: 2 }, { name: "tacet", apiVersion: 1 }])("rejects unrelated or incompatible endpoints", async (info) => {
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

  it("pins the selection across boots until an explicit change, even at the same address", () => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => store.set(k, v),
      removeItem: (k: string) => store.delete(k),
    });
    rememberServer("http://nas", "home");
    expect(initialServer("standalone")?.serverId).toBe("home");
    expect(initialServer("standalone", "http://other")?.serverId).toBeUndefined();
    rememberServer(null);
    expect(localStorage.getItem("tacet.serverId")).toBeNull();
    rememberServer("http://nas", "replacement");
    expect(initialServer("standalone")?.serverId).toBe("replacement");
  });

  it("rejects a replacement before requesting account scope, even after a successful probe", async () => {
    const info = { name: "tacet", apiVersion: 2, contractRevision: 2 };
    const fetch = vi.fn()
      .mockResolvedValueOnce(Response.json({ ...info, serverId: "home" }))
      .mockResolvedValueOnce(Response.json({ ...info, serverId: "other" }));
    vi.stubGlobal("fetch", fetch);
    const selected = await connectToServer("http://nas", new AbortController().signal);
    await expect(verifyServerScope(selected.client, selected.serverId)).rejects.toThrow("Change server");
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  describe("known server identity", () => {
    const lan = "http://192.168.1.42:4320";
    const ts = "http://100.88.10.5:4320";
    const info = (serverId?: string, tailscaleUrl?: string) =>
      Response.json({ name: "tacet", apiVersion: 2, contractRevision: 2, serverId, tailscaleUrl });

    it("rejects another LAN server with no advertised URL when fallback is offline", async () => {
      vi.stubGlobal("fetch", vi.fn().mockResolvedValueOnce(info("other")).mockRejectedValueOnce(new Error("offline")));
      expect(await probeReachableServer(lan, ts, { knownServerId: "home" }))
        .toEqual({ url: null, serverId: null, primaryForeign: true });
    });

    it.each(["other", undefined])("rejects an unverified identity (%s) on either route", async serverId => {
      vi.stubGlobal("fetch", vi.fn().mockImplementation(async () => info(serverId, ts)));
      for (const fallback of [null, lan, ts]) {
        expect((await probeReachableServer(lan, fallback, { knownServerId: "home" })).url).toBeNull();
      }
    });

    it("rejects a foreign fallback when LAN is offline", async () => {
      vi.stubGlobal("fetch", vi.fn().mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce(info("other")));
      expect((await probeReachableServer(lan, ts, { knownServerId: "home" })).url).toBeNull();
    });

    it("asks for an explicit change when neither route matches at boot", async () => {
      vi.stubGlobal("fetch", vi.fn().mockImplementation(async () => info("other")));
      await expect(resolveReachableServer(lan, ts, undefined, "home")).rejects.toThrow("Change server");
    });

    it("prefers a matching LAN identity without requiring Tailscale", async () => {
      const fetch = vi.fn().mockResolvedValueOnce(info("home"));
      vi.stubGlobal("fetch", fetch);
      expect(await resolveReachableServer(lan, ts, undefined, "home")).toBe(lan);
      expect(fetch).toHaveBeenCalledTimes(1);
    });

    it("boots via the matching fallback despite a foreign LAN server advertising the same URL", async () => {
      vi.stubGlobal("fetch", vi.fn().mockResolvedValueOnce(info("other", ts)).mockResolvedValueOnce(info("home")));
      expect(await resolveReachableServer(lan, ts, undefined, "home")).toBe(ts);
    });
  });

  it("validates Tailscale fallback URLs and prefers local before falling back to Tailscale", async () => {
    expect(normalizeTailscaleUrl("https://kamek.tail94dbe.ts.net/")).toBe("https://kamek.tail94dbe.ts.net");
    expect(normalizeTailscaleUrl("http://100.88.10.5:4320/")).toBe("http://100.88.10.5:4320");
    expect(normalizeTailscaleUrl("https://evil.example.com")).toBeNull();
    expect(normalizeTailscaleUrl("https://kamek.tail94dbe.ts.net/extra")).toBeNull();

    // Primary reachable with matching tailscaleUrl -> fast-path stays on local/LAN in 1 request
    const fetchLocalOk = vi.fn().mockResolvedValue(
      Response.json({
        name: "tacet",
        apiVersion: 2, contractRevision: 2,
        serverId: "srv-home",
        tailscaleUrl: "http://kamek.tail94dbe.ts.net:4320",
      }),
    );
    vi.stubGlobal("fetch", fetchLocalOk);
    expect(
      await resolveReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toBe("http://192.168.1.42:4320");
    expect(fetchLocalOk).toHaveBeenCalledTimes(1);

    // Different Tacet server at the same RFC1918 IP on another LAN (different tailscaleUrl) -> uses Tailscale
    const fetchDifferentTs = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          name: "tacet",
          apiVersion: 2, contractRevision: 2,
          serverId: "srv-office",
          tailscaleUrl: "http://office.tail94dbe.ts.net:4320",
        }),
      )
      .mockResolvedValueOnce(
        Response.json({
          name: "tacet",
          apiVersion: 2, contractRevision: 2,
          serverId: "srv-home",
          tailscaleUrl: "http://kamek.tail94dbe.ts.net:4320",
        }),
      );
    vi.stubGlobal("fetch", fetchDifferentTs);
    expect(
      await probeReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toEqual({ url: "http://kamek.tail94dbe.ts.net:4320", serverId: "srv-home", primaryForeign: true });

    // Proven-foreign office LAN server + unreachable Tailscale -> never boots against the foreign LAN server
    const fetchForeignAndOffline = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          name: "tacet",
          apiVersion: 2, contractRevision: 2,
          serverId: "srv-office",
          tailscaleUrl: "http://office.tail94dbe.ts.net:4320",
        }),
      )
      .mockRejectedValueOnce(new Error("tailscale offline"));
    vi.stubGlobal("fetch", fetchForeignAndOffline);
    expect(
      await resolveReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toBe("http://kamek.tail94dbe.ts.net:4320");

    // Different Tacet server on office LAN with no tailscaleUrl -> cross-check serverId rejects office LAN
    const fetchDifferentId = vi
      .fn()
      .mockResolvedValueOnce(Response.json({ name: "tacet", apiVersion: 2, contractRevision: 2, serverId: "srv-office" }))
      .mockResolvedValueOnce(Response.json({ name: "tacet", apiVersion: 2, contractRevision: 2, serverId: "srv-home" }));
    vi.stubGlobal("fetch", fetchDifferentId);
    expect(
      await probeReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toEqual({ url: "http://kamek.tail94dbe.ts.net:4320", serverId: "srv-home" });

    // Canonical storage key stays pinned to primary server across LAN <-> Tailscale roams
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => storage.set(k, v),
      removeItem: (k: string) => storage.delete(k),
    });
    rememberServer("http://192.168.1.42:4320");
    expect(canonicalServerKey("http://kamek.tail94dbe.ts.net:4320/")).toBe("http://192.168.1.42:4320/");
    rememberServer(null);
    expect(canonicalServerKey("/")).toBe("/");

    // Primary unreachable -> falls back to Tailscale
    const fetchFallback = vi
      .fn()
      .mockRejectedValueOnce(new Error("timeout"))
      .mockResolvedValueOnce(Response.json({ name: "tacet", apiVersion: 2, contractRevision: 2 }));
    vi.stubGlobal("fetch", fetchFallback);
    expect(
      await resolveReachableServer("http://192.168.1.42:4320", "http://kamek.tail94dbe.ts.net:4320"),
    ).toBe("http://kamek.tail94dbe.ts.net:4320");
    expect(fetchFallback).toHaveBeenCalledTimes(2);

    // Primary returns an unrelated service on a different LAN -> falls back to Tailscale
    const fetchForeignLan = vi
      .fn()
      .mockResolvedValueOnce(Response.json({ name: "other-app", apiVersion: 2, contractRevision: 2 }))
      .mockResolvedValueOnce(Response.json({ name: "tacet", apiVersion: 2, contractRevision: 2 }));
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
