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

it("uses eligible server shelves in order, isolating failures and ignoring unsupported links", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const requests: string[] = [];
  vi.stubGlobal("fetch", async (url: string) => {
    requests.push(url);
    if (url === "/api/v1/home") return Response.json({ libraryEmpty: false, sections: [
      { id: "seasonal", title: "From the server", kind: "albums", path: "/api/v1/season?limit=3" },
      { id: "broken", title: "Unavailable", kind: "albums", path: "/api/v1/broken" },
      { id: "recently-added", title: "New here", kind: "albums", path: "/api/v1/added" },
      { id: "unsafe", title: "Unsafe", kind: "albums", path: "//other.example/" },
      { id: "malformed", title: "Broken", kind: "albums", path: null },
      null,
      { id: "future", title: "Future", kind: "unknown", path: "/api/v1/future" },
    ] });
    if (url === "/api/v1/broken") return new Response(null, { status: 403 });
    return Response.json({ mixes: [], items: [{ id: url, title: "Album", artist: "artist", source: "local", trackCount: 1 }] });
  });
  const client = createQueryClient();
  const container = document.createElement("div");
  const root = createRoot(container);
  try {
    await act(async () => root.render(<QueryClientProvider client={client}><MemoryRouter>
      <HomeView libraryStatus={null} qobuzStatus={null} onOpenAlbum={vi.fn()} onNavigate={vi.fn()} onPlay={vi.fn()} onOpenMix={vi.fn()} />
    </MemoryRouter></QueryClientProvider>));
    await vi.waitFor(() => expect(container.textContent).toContain("New here"));
    expect(container.textContent).toMatch(/From the server.*Unavailable.*New here/);
    expect(container.textContent).not.toContain("Your library is empty");
    expect(requests).toEqual(["/api/v1/home", "/api/v1/season?limit=3", "/api/v1/broken", "/api/v1/added"]);
  } finally {
    await act(() => root.unmount());
    client.clear();
    vi.unstubAllGlobals();
  }
});

it("switches both release rows without showing or joining the previous account's refresh", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const pending: ((title: string) => void)[] = [];
  const row = (title: string) => ({ items: [{ id: title, title, artist: "artist", source: "qobuz", trackCount: 1 }] });
  vi.stubGlobal("fetch", async (url: string) => {
    if (url === "/api/v1/home") return Response.json({ libraryEmpty: false, sections: releases });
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
  const releases = [
    { id: "new-releases", title: "New releases for you", kind: "albums", path: "/api/v1/releases/for-you?limit=24" },
    { id: "popular", title: "Popular picks for you", kind: "albums", path: "/api/v1/releases/popular?limit=24" },
  ];
  try {
    for (const status of [first, second]) {
      client.setQueryData(queryKeys.home(qobuzSession(status)), { libraryEmpty: false, sections: releases });
    }
    client.setQueryData(queryKeys.home(null), { libraryEmpty: false, sections: [] });
    for (const [i, key] of [queryKeys.recentReleases, queryKeys.popularReleases].entries()) {
      client.setQueryData(key(releases[i].path, qobuzSession(first)), row("first account"), { updatedAt: 1 });
    }
    await render(first);
    expect(container.querySelectorAll('[aria-label="Open first account by artist"]')).toHaveLength(2);
    await render(second);
    expect(container.textContent).not.toContain("first account");
    expect(pending).toHaveLength(4);
    await act(async () => {
      pending.slice(2).forEach(resolve => resolve("second account"));
      pending.slice(0, 2).forEach(resolve => resolve("late first response"));
      await vi.waitFor(() => expect(client.getQueryData(queryKeys.popularReleases(releases[1].path, qobuzSession(second)))).toEqual(row("second account")));
    });
    expect(container.querySelectorAll('[aria-label="Open second account by artist"]')).toHaveLength(2);
    expect(container.textContent).not.toContain("late first response");
    releases.length = 0;
    await render({ ...second, authenticated: false });
    expect(container.textContent).not.toContain("for you");
    expect(pending).toHaveLength(4);
  } finally {
    await act(() => root.unmount());
    client.clear();
    vi.unstubAllGlobals();
  }
});

it.each([1, 2, 3])("mounts and requests just one %i-column page of Home mixes at a time", async columns => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const mixes = Array.from({ length: 6 }, (_, i) => ({
    id: `day-${i + 1}`, mixNumber: i + 1, source: "daily", artistName: `Artist ${i + 1}`,
  }));
  const requests: string[] = [];
  vi.stubGlobal("fetch", async (url: string) => {
    const id = String(url).split("/mixes/")[1];
    if (id) requests.push(id);
    return Response.json({ items: [], tracks: [] });
  });
  const style = document.head.appendChild(document.createElement("style"));
  style.textContent = `.grid { grid-template-columns: ${Array(columns).fill("300px").join(" ")}; }`;
  const client = createQueryClient();
  client.setQueryData(["server", "/api/v1/info"], { capabilities: {} }); // Legacy preview path
  client.setQueryData(queryKeys.home(null), { libraryEmpty: false, sections: [
    { id: "mixes", title: "Today's mixes", kind: "mixes", path: "/api/v1/mixes" },
  ] });
  client.setQueryData(queryKeys.mixes.list(), { mixes });
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  try {
    await act(async () => root.render(<QueryClientProvider client={client}><MemoryRouter>
      <HomeView libraryStatus={null} qobuzStatus={null} onOpenAlbum={vi.fn()} onNavigate={vi.fn()} onPlay={vi.fn()} onOpenMix={vi.fn()} />
    </MemoryRouter></QueryClientProvider>));
    const next = container.querySelector<HTMLButtonElement>(`[aria-label="Next page of Today's mixes"]`);
    for (let start = 0; start < mixes.length; start += columns) {
      expect(Array.from(container.querySelectorAll('[aria-label^="Play Daily mix"]'), el => el.ariaLabel)).toEqual(
        mixes.slice(start, start + columns).map(mix => `Play Daily mix ${mix.mixNumber}`),
      );
      expect(requests).toEqual(mixes.slice(0, start + columns).map(mix => mix.id));
      if (start + columns < mixes.length) await act(() => next!.click());
    }
    expect(next?.getAttribute("aria-disabled")).toBe("true");
  } finally {
    await act(() => root.unmount());
    client.clear();
    style.remove();
    container.remove();
    vi.unstubAllGlobals();
  }
});
