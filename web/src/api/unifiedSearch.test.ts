import { expect, it, vi } from "vitest";
import { TacetClient } from "./client";

it("encodes unified search and the opt-in artist variant", async () => {
  const fetchImpl = vi.fn<typeof fetch>().mockImplementation(async () => Response.json({}));
  const client = new TacetClient({ fetchImpl });
  await client.getUnifiedSearch("a & b", "library", 5);
  await client.qobuzArtist({ id: 99, additionalOnly: true });
  expect(fetchImpl.mock.calls.map(([url]) => url)).toEqual([
    "/api/v2/search?q=a+%26+b&tier=library&limit=5",
    "/api/v2/qobuz/artist?id=99&additionalOnly=true",
  ]);
});

it.each([404, 500])("surfaces search errors (%i) without rebuilding results from raw feeds", async status => {
  const fetchImpl = vi.fn<typeof fetch>().mockResolvedValueOnce(new Response("", { status }));
  const client = new TacetClient({ fetchImpl });
  await expect(client.getUnifiedSearch("miles")).rejects.toMatchObject({ status });
  expect(fetchImpl).toHaveBeenCalledTimes(1);
});
