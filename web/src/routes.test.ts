import { describe, expect, it } from "vitest";
import {
  albumPath,
  artistPath,
  decodeAlbumKey,
  decodePlaylistKey,
  encodeAlbumKey,
  mixIdFromRoute,
  mixPath,
  playlistPath,
  sectionFromPathname,
  slugify,
} from "./routes";

describe("routes", () => {
  it("maps pathnames to active sidebar sections", () => {
    expect(sectionFromPathname("/")).toBe("home");
    expect(sectionFromPathname("/search")).toBe("search");
    expect(sectionFromPathname("/albums")).toBe("albums");
    expect(sectionFromPathname("/albums/Al-Green-Greatest-Hits/local-e9c2e2a2")).toBe("albums");
    expect(sectionFromPathname("/artists")).toBe("artists");
    expect(sectionFromPathname("/artists/Miles%20Davis")).toBe("artists");
    expect(sectionFromPathname("/songs")).toBe("songs");
    expect(sectionFromPathname("/playlists")).toBe("playlists");
    expect(sectionFromPathname("/playlists/local-e1566d6f")).toBe("playlists");
    expect(sectionFromPathname("/qobuz")).toBe("qobuz");
    expect(sectionFromPathname("/radio")).toBe("radio");
    expect(sectionFromPathname("/radio/")).toBe("radio");
    expect(sectionFromPathname("/settings")).toBe("settings");
    expect(sectionFromPathname("/unknown")).toBe("home");
  });

  it("slugifies accents and punctuation while preserving case", () => {
    expect(slugify("Al Green")).toBe("Al-Green");
    expect(slugify("Kind of Blue (Legacy Edition)")).toBe("Kind-of-Blue-Legacy-Edition");
    expect(slugify("Björk")).toBe("Bjork");
    expect(slugify("AC/DC")).toBe("AC-DC");
  });

  it("encodes and decodes album keys without %3A and preserves hyphens in remote IDs", () => {
    expect(encodeAlbumKey("local:9a3f01")).toBe("local-9a3f01");
    expect(decodeAlbumKey("local-9a3f01")).toBe("local:9a3f01");
    expect(encodeAlbumKey("qobuz:abc-def-123")).toBe("qobuz-abc-def-123");
    expect(decodeAlbumKey("qobuz-abc-def-123")).toBe("qobuz:abc-def-123");
    // Legacy colon-separated IDs still decode cleanly.
    expect(decodeAlbumKey("local:9a3f01")).toBe("local:9a3f01");
  });

  it("builds human-readable /albums/<artist-album>/<key> URLs", () => {
    expect(albumPath("local:e9c2e2a2438c59ce", { artist: "Al Green", title: "Greatest Hits" })).toBe(
      "/albums/Al-Green-Greatest-Hits/local-e9c2e2a2438c59ce",
    );
    expect(albumPath("qobuz:006025", { artist: "Miles Davis", title: "Kind of Blue" })).toBe(
      "/albums/Miles-Davis-Kind-of-Blue/qobuz-006025",
    );
    expect(albumPath("local:9a3f01")).toBe("/albums/local-9a3f01");
  });

  it("encodes artist names including slashes and optional qobuzId", () => {
    expect(artistPath("Miles Davis")).toBe("/artists/Miles%20Davis");
    expect(artistPath("AC/DC")).toBe("/artists/AC%2FDC");
    expect(artistPath("Al Green", 4201)).toBe("/artists/Al%20Green?qobuzId=4201");
  });

  it("round-trips mix routes through readable artist/variation paths", () => {
    expect(mixPath("fiona-apple:53218")).toBe("/mixes/fiona-apple/53218");
    expect(mixIdFromRoute("fiona-apple", "53218")).toBe("fiona-apple:53218");
    // Malformed ids fall back to the routable mixes index, never a dead URL.
    expect(mixPath("garbage")).toBe("/mixes");
    expect(mixPath("a:1:2")).toBe("/mixes");
  });

  it("passes malformed route params through without throwing", () => {
    // React Router hands us the raw token when an escape is invalid; the
    // helper must not double-decode and throw URIError during render.
    expect(() => mixIdFromRoute("%zz", "1")).not.toThrow();
    expect(mixIdFromRoute("%zz", "1")).toBe("%zz:1");
  });

  it("encodes and decodes playlist routes for local and Qobuz playlists", () => {
    expect(playlistPath("local:e1566d6f")).toBe("/playlists/local-e1566d6f");
    expect(playlistPath("qobuz:3346384")).toBe("/playlists/qobuz-3346384");
    expect(decodePlaylistKey("local-e1566d6f")).toBe("local:e1566d6f");
    expect(decodePlaylistKey("qobuz-3346384")).toBe("qobuz:3346384");
  });
});
