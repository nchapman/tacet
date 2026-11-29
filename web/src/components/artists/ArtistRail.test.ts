import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import type { ArtistSummary, PagedResponse } from "@/api/types";
import { ARTIST_PAGE_SIZE, findCachedArtistSummary } from "@/components/artists/ArtistRail";
import { queryKeys } from "@/lib/query";

describe("findCachedArtistSummary", () => {
  it("finds artists case-insensitively across any cached artist page", () => {
    const client = new QueryClient();
    const page0: PagedResponse<ArtistSummary> = {
      items: [{ name: "Bill Evans", albumCount: 3, trackCount: 20, providers: ["local"] }],
      total: 150,
      offset: 0,
      limit: ARTIST_PAGE_SIZE,
    };
    const page1: PagedResponse<ArtistSummary> = {
      items: [{ name: "Miles Davis", albumCount: 8, trackCount: 54, providers: ["local"] }],
      total: 150,
      offset: ARTIST_PAGE_SIZE,
      limit: ARTIST_PAGE_SIZE,
    };

    client.setQueryData(queryKeys.library.artists({ limit: ARTIST_PAGE_SIZE, offset: 0 }), page0);
    client.setQueryData(
      queryKeys.library.artists({ limit: ARTIST_PAGE_SIZE, offset: ARTIST_PAGE_SIZE }),
      page1,
    );

    expect(findCachedArtistSummary(client, "miles davis")).toEqual(page1.items[0]);
    expect(findCachedArtistSummary(client, "BILL EVANS")).toEqual(page0.items[0]);
    expect(findCachedArtistSummary(client, "Unknown Artist")).toBeUndefined();
    expect(findCachedArtistSummary(client, "")).toBeUndefined();
  });
});
