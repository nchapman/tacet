import { afterEach, describe, expect, it, vi } from "vitest";
import { bakedServer, connectToServer, initialServer, normalizeServerUrl, rememberServer } from "./serverConnection";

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
    expect(initialServer("standalone")).toEqual({ baseUrl: "http://nas.local:4320", remembered: true });
    expect(initialServer("standalone", "https://music.example")).toEqual({ baseUrl: "https://music.example", remembered: false });

    localStorage.setItem("tacet.serverUrl", "not a url");
    expect(initialServer("standalone")).toBeNull();
    expect(localStorage.getItem("tacet.serverUrl")).toBeNull();
  });
});
