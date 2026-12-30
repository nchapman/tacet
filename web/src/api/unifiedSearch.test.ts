import { expect, it, vi } from "vitest";
import { TacetClient } from "./client";

it("encodes unified search and the opt-in artist variant", async () => {
  const fetchImpl = vi.fn<typeof fetch>().mockImplementation(async () => Response.json({}));
  const client = new TacetClient({ fetchImpl });
  await client.getUnifiedSearch("a & b", "library", 5);
  await client.qobuzArtist({ id: 99, additionalOnly: true });
  expect(fetchImpl.mock.calls.map(([url]) => url)).toEqual([
    "/api/v1/search?q=a+%26+b&tier=library&limit=5",
    "/api/v1/qobuz/artist?id=99&additionalOnly=true",
  ]);
});

it("keeps legacy library results when the remote search fails", async () => {
  const library = { query: "miles", artists: [], tracks: [], albums: [] };
  const fetchImpl = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(new Response("", { status: 404 }))
    .mockResolvedValueOnce(Response.json(library))
    .mockResolvedValueOnce(new Response("offline", { status: 503 }));
  const client = new TacetClient({ fetchImpl });
  await expect(client.getUnifiedSearch("miles")).resolves.toEqual({
    library, remote: null, remoteError: expect.stringContaining("offline"),
  });
});

it("falls back to raw legacy feeds only on a missing endpoint", async () => {
  const library = { query: "miles", artists: [], tracks: [], albums: [] };
  const remote = { artists: [], tracks: [], albums: [] };
  const fetchImpl = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(new Response("", { status: 404 }))
    .mockResolvedValueOnce(Response.json(library))
    .mockResolvedValueOnce(Response.json(remote))
    .mockResolvedValueOnce(new Response("", { status: 500 }));
  const client = new TacetClient({ fetchImpl });
  await expect(client.getUnifiedSearch("miles")).resolves.toEqual({ library, remote });
  expect(fetchImpl.mock.calls.map(([url]) => url)).toEqual([
    "/api/v1/search?q=miles&tier=all&limit=8",
    "/api/v1/library/search?q=miles&limit=8",
    "/api/v1/qobuz/search?q=miles&limit=8",
  ]);
  await expect(client.getUnifiedSearch("error")).rejects.toMatchObject({ status: 500 });
  expect(fetchImpl).toHaveBeenCalledTimes(4);
});
