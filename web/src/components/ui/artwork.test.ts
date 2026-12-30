import { describe, expect, it } from "vitest";
import { isArtworkLoaded, markArtworkLoaded, resolveArtworkSrc } from "./artwork";

describe("artwork helpers", () => {
  it("appends fixed width buckets for /media/art/ URLs and rejects legacy provider artwork", () => {
    expect(resolveArtworkSrc("/media/art/abc123", "sm")).toBe("/media/art/abc123?w=400");
    expect(resolveArtworkSrc("/media/art/abc123", "lg")).toBe("/media/art/abc123?w=1000");
    expect(resolveArtworkSrc("/media/art/abc123?w=400", "lg")).toBe("/media/art/abc123?w=400");
    expect(resolveArtworkSrc("https://static.qobuz.com/images/cover.jpg", "lg")).toBe("");
    expect(resolveArtworkSrc("/media/art/remote?url=old")).toBe("");
    expect(resolveArtworkSrc("/media/art/qobuz/id?v=abc", "lg")).toBe("/media/art/qobuz/id?v=abc&w=1000");
    markArtworkLoaded(resolveArtworkSrc("/media/art/qobuz/id?v=abc"));
    expect(isArtworkLoaded(resolveArtworkSrc("/media/art/qobuz/id?v=def"))).toBe(false);
    expect(resolveArtworkSrc(undefined)).toBe("");
  });

  it("tracks loaded artwork URLs in the session cache", () => {
    const url = "/media/art/test-cache-entry?w=400";
    expect(isArtworkLoaded(url)).toBe(false);
    markArtworkLoaded(url);
    expect(isArtworkLoaded(url)).toBe(true);
    expect(isArtworkLoaded("")).toBe(false);
  });
});
