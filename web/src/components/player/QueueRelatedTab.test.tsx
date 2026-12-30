// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import type { Track } from "@/api/types";
import { QueueRelatedTab } from "./QueueRelatedTab";

function track(id: string): Track {
  return { id, title: id, source: "local", album: "Album", artist: "Artist", durationSec: 120, mime: "audio/flac", ext: ".flac" };
}

it("renders server-ordered suggestions and degrades on older servers without querying similarity or radio", async () => {
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({
      tracks: [track("Zulu"), track("Alpha")],
      effectiveMode: "smart",
      availableModes: ["smart", "qobuz"],
      fallback: true,
    }))
    .mockResolvedValueOnce(new Response("not found", { status: 404 }));
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", request);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const container = document.createElement("div");
  const root = createRoot(container);
  async function render(seed: string) {
    await act(() => root.render(
      <QueryClientProvider client={client}>
        <QueueRelatedTab currentTrack={track(seed)} onAdd={vi.fn()} />
      </QueryClientProvider>,
    ));
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  }
  try {
    await render("seed1");
    expect(container.textContent).toMatch(/Zulu.*Alpha/);
    await render("seed2");
    expect(container.textContent).toBe("Suggestions unavailable on this server");
    expect(request.mock.calls.map(([url]) => String(url))).toEqual([
      expect.stringContaining("/tracks/seed1/suggestions?limit=20"),
      expect.stringContaining("/tracks/seed2/suggestions?limit=20"),
    ]);
  } finally {
    await act(() => root.unmount());
    client.clear();
    vi.unstubAllGlobals();
  }
});
