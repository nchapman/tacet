// @vitest-environment jsdom
import { QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { expect, it, vi } from "vitest";
import type { QobuzStatus } from "@/api/types";
import { useServerSyncEffects } from "@/hooks/useAppEffects";
import { createQueryClient, qobuzSession, queryKeys } from "@/lib/query";
import { HomeView } from "./HomeView";

it("switches both release rows without showing or joining the previous account's refresh", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const pending: ((title: string) => void)[] = [];
  const row = (title: string) => ({ items: [{ id: title, title, artist: "artist", source: "qobuz", trackCount: 1 }] });
  vi.stubGlobal("fetch", async (url: string) => {
    if (String(url).includes("/releases/")) {
      return new Promise<Response>((resolve) => pending.push(title => resolve(Response.json(row(title)))));
    }
    return Response.json({ items: [], mixes: [] });
  });
  const client = createQueryClient();
  const first: QobuzStatus = { configured: true, authenticated: true, authGen: 0, maxFormatId: 27, maxQuality: "flac_24_192" };
  const second = { ...first, authGen: 1 }; // token-only accounts: neither has a display name
  const container = document.createElement("div");
  const root = createRoot(container);
  function Home({ status }: { status: QobuzStatus }) {
    useServerSyncEffects(undefined, status);
    return <HomeView libraryStatus={null} qobuzStatus={status} onOpenAlbum={vi.fn()} onNavigate={vi.fn()} onPlay={vi.fn()} onOpenMix={vi.fn()} />;
  }
  const render = (status: QobuzStatus) => act(async () => root.render(
    <QueryClientProvider client={client}><MemoryRouter><Home status={status} /></MemoryRouter></QueryClientProvider>,
  ));
  try {
    for (const key of [queryKeys.recentReleases, queryKeys.popularReleases]) {
      client.setQueryData(key(24, qobuzSession(first)), row("first account"), { updatedAt: 1 });
    }
    await render(first);
    expect(container.querySelectorAll('[aria-label="Open first account by artist"]')).toHaveLength(2);
    await render(second);
    expect(container.textContent).not.toContain("first account");
    expect(pending).toHaveLength(4);
    await act(async () => {
      pending.slice(2).forEach(resolve => resolve("second account"));
      pending.slice(0, 2).forEach(resolve => resolve("late first response"));
      await vi.waitFor(() => expect(client.getQueryData(queryKeys.popularReleases(24, qobuzSession(second)))).toEqual(row("second account")));
    });
    expect(container.querySelectorAll('[aria-label="Open second account by artist"]')).toHaveLength(2);
    expect(container.textContent).not.toContain("late first response");
    await render({ ...second, authenticated: false });
    expect(container.textContent).not.toContain("for you");
    expect(pending).toHaveLength(4);
  } finally {
    await act(() => root.unmount());
    client.clear();
    vi.unstubAllGlobals();
  }
});
