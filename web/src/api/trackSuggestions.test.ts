import { expect, it, vi } from "vitest";
import { TacetClient } from "./client";

it("requests final suggestions, preserving server order and explicit personalized mode", async () => {
  const fixture = {
    tracks: ["b", "a"].map((id) => ({
      id, source: "local", title: id, artist: "Artist", album: "Album", durationSec: 120, mime: "audio/flac", ext: ".flac",
    })),
    effectiveMode: "personalized",
    availableModes: ["personalized", "smart"],
    fallback: true,
  };
  const fetchImpl = vi.fn<typeof fetch>(async () => Response.json(fixture));
  const client = new TacetClient({ baseUrl: "http://localhost:8080", fetchImpl });
  expect(await client.getTrackSuggestions("local:t1")).toEqual(fixture);
  await client.getTrackSuggestions("local:t1", 10, undefined, "personalized");
  const url = "http://localhost:8080/api/v1/tracks/local%3At1/suggestions";
  expect(fetchImpl.mock.calls.map(([path]) => path)).toEqual([
    `${url}?limit=20`, `${url}?limit=10&mode=personalized`,
  ]);
});

it("treats missing suggestions as unsupported without requesting preview, but surfaces other failures", async () => {
  const fetchImpl = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(new Response("not found", { status: 404 }))
    .mockResolvedValueOnce(new Response("unavailable", { status: 503 }));
  const client = new TacetClient({ baseUrl: "http://localhost:8080", fetchImpl });
  expect(await client.getTrackSuggestions("t1")).toBeNull();
  await expect(client.getTrackSuggestions("t1")).rejects.toMatchObject({ status: 503 });
  expect(fetchImpl).toHaveBeenCalledTimes(2);
});
