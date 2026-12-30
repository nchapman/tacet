// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tacetClient } from "@/api/client";
import type { MixDetail, PlaylistDetail, Track } from "@/api/types";
import { MixCard } from "@/components/MixCard";
import { MixView } from "@/components/MixView";
import { resetHome } from "@/lib/home";
import { TooltipProvider } from "@/components/ui/tooltip";

let root: Root;
let container: HTMLDivElement;

function mkTrack(overrides: Partial<Track> = {}): Track {
  return {
    id: "qobuz:200",
    source: "qobuz",
    sourceType: "remote",
    provider: "qobuz",
    externalId: "200",
    title: "English Harbour",
    artist: "The Barr Brothers",
    album: "Sleepers",
    albumId: "qobuz:900",
    durationSec: 300,
    mime: "audio/flac",
    ext: ".flac",
    artworkUrl: "https://example.com/art.jpg",
    isrc: "",
    ...overrides,
  };
}

function mkMix(overrides: Partial<MixDetail> = {}): MixDetail {
  return {
    id: "the-barr-brothers:5324033",
    source: "daily",
    mixNumber: 1,
    artistName: "The Barr Brothers",
    artworkUrl: "",
    tracks: [mkTrack(), mkTrack({ id: "local:t1", source: "local", sourceType: "local", provider: "local", title: "Neon Skyline" })],
    ...overrides,
  };
}

function mkCreatedPlaylist(id = "local:p1"): PlaylistDetail {
  return {
    id,
    name: "Daily mix 1 · The Barr Brothers",
    description: "",
    source: "local",
    isReadOnly: false,
    trackCount: 2,
    durationSec: 510,
    mosaicArtworkUrls: [],
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z",
    items: [],
  };
}

function makeQueryClient() {
  return new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } });
}

async function flush() {
  for (let i = 0; i < 2; i++) {
    await act(async () => {
      await Promise.resolve();
      await new Promise((r) => setTimeout(r, 0));
    });
  }
}

beforeEach(() => {
  vi.spyOn(tacetClient, "request").mockResolvedValue({ sections: [] });
  vi.spyOn(tacetClient, "info").mockRejectedValue(new Error("unexpected probe"));
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function renderView(qc: QueryClient, onPlay = vi.fn(), onAdd = vi.fn()) {
  const node: ReactNode = (
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <MixView
          mixId="the-barr-brothers:5324033"
          onPlay={onPlay}
          onAdd={onAdd}
          onOpenAlbumId={vi.fn()}
          onOpenArtist={vi.fn()}
          onOpenPlaylist={vi.fn()}
          onBack={vi.fn()}
        />
      </TooltipProvider>
    </QueryClientProvider>
  );
  await act(async () => {
    root.render(node);
  });
  await flush();
  await flush();
}

const saveButton = () =>
  Array.from(container.querySelectorAll("button")).find((b) =>
    b.textContent?.includes("Save as playlist"),
  );

describe("mix queue sources", () => {
  it("plays a card by ID without probing capabilities or loading a preview", async () => {
    const mix = mkMix();
    const onPlay = vi.fn();
    const detail = vi.spyOn(tacetClient, "getMix").mockResolvedValue(mix);
    await act(async () => root.render(
      <QueryClientProvider client={makeQueryClient()}>
        <MixCard scope={null} mix={mix} onOpenMix={vi.fn()} onPlay={onPlay} />
        <MixCard scope={null} mix={mkMix({ id: "another:2", mixNumber: 2 })} onOpenMix={vi.fn()} onPlay={onPlay} />
      </QueryClientProvider>,
    ));
    await act(async () => {
      const play = container.querySelector<HTMLButtonElement>('[aria-label="Play Daily mix 1"]')!;
      play.focus();
      play.click();
    });
    await flush();
    expect(tacetClient.info).not.toHaveBeenCalled();
    expect(detail).not.toHaveBeenCalled();
    expect(onPlay).toHaveBeenCalledWith({ type: "mix", mixId: mix.id }, 0);
  });

  it("hides the previous mix while rechecking the edition and ignores late tracklists", async () => {
    const client = makeQueryClient();
    vi.mocked(tacetClient.request).mockResolvedValue({ homeScope: "a", sections: [{ id: "mixes" }] });
    const getMix = vi.spyOn(tacetClient, "getMix").mockResolvedValue(mkMix());
    await renderView(client);
    expect(container.textContent).toContain("Neon Skyline");
    let finish!: (mix: MixDetail) => void;
    getMix.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    void client.invalidateQueries({ queryKey: ["mixes"] });
    let verify!: (manifest: unknown) => void;
    vi.mocked(tacetClient.request).mockImplementationOnce(() => new Promise(resolve => { verify = resolve; }));
    resetHome(client);
    await flush();
    expect(container.textContent).not.toContain("Neon Skyline");
    getMix.mockResolvedValue(mkMix({ tracks: [mkTrack({ title: "New account" })] }));
    verify({ homeScope: "b", sections: [{ id: "mixes" }] });
    await flush();
    finish(mkMix());
    await flush();
    expect(container.textContent).toContain("New account");
    expect(container.textContent).not.toContain("Neon Skyline");
    vi.mocked(tacetClient.request).mockResolvedValue({ homeScope: "disabled", sections: [] });
    resetHome(client);
    await flush();
    expect(container.textContent).toContain("Mix not found");
    expect(getMix).toHaveBeenCalledTimes(3);
  });

  it("plays rows and inserts the mix by ID", async () => {
    const mix = mkMix();
    const onPlay = vi.fn();
    const onAdd = vi.fn();
    const detail = vi.spyOn(tacetClient, "getMix").mockResolvedValue(mix);
    await renderView(makeQueryClient(), onPlay, onAdd);
    await act(async () => {
      Array.from(container.querySelectorAll("button")).find(b => b.textContent === "Neon Skyline")!.click();
      container.querySelector<HTMLButtonElement>('[aria-label="Play next"]')!.click();
    });
    const source = { type: "mix", mixId: mix.id };
    expect(onPlay).toHaveBeenCalledWith(source, 1);
    expect(onAdd).toHaveBeenCalledWith(source, "next");
    expect(detail).toHaveBeenCalledTimes(1);
  });
});

describe("MixView save as playlist", () => {
  it("saves full track snapshots so Qobuz tracks keep title and artist", async () => {
    const mix = mkMix();
    vi.spyOn(tacetClient, "getMix").mockResolvedValue(mix);
    const create = vi
      .spyOn(tacetClient, "createPlaylist")
      .mockResolvedValue(mkCreatedPlaylist());
    const qc = makeQueryClient();

    await renderView(qc);
    await act(async () => {
      saveButton()?.click();
    });
    await flush();

    expect(create).toHaveBeenCalledTimes(1);
    const req = create.mock.calls[0]![0];
    // Ids alone are not enough: Qobuz tracks are absent from the local catalog,
    // so the saved playlist must carry the track snapshot itself.
    expect(req.trackIds).toBeUndefined();
    expect(req.tracks?.length).toBe(mix.tracks.length);
    expect(req.tracks?.[0]).toMatchObject({
      trackId: "qobuz:200",
      title: "English Harbour",
      artist: "The Barr Brothers",
      album: "Sleepers",
    });
  });

  it("opens the saved playlist after saving", async () => {
    vi.spyOn(tacetClient, "getMix").mockResolvedValue(mkMix());
    vi.spyOn(tacetClient, "createPlaylist").mockResolvedValue(mkCreatedPlaylist("local:p9"));
    const qc = makeQueryClient();
    const onOpenPlaylist = vi.fn();
    const node: ReactNode = (
      <QueryClientProvider client={qc}>
        <TooltipProvider>
          <MixView
            mixId="the-barr-brothers:5324033"
            onPlay={vi.fn()}
            onAdd={vi.fn()}
            onOpenAlbumId={vi.fn()}
            onOpenArtist={vi.fn()}
            onOpenPlaylist={onOpenPlaylist}
            onBack={vi.fn()}
          />
        </TooltipProvider>
      </QueryClientProvider>
    );
    await act(async () => {
      root.render(node);
    });
    await flush();
    await flush();
    await act(async () => {
      saveButton()?.click();
    });
    await flush();

    expect(onOpenPlaylist).toHaveBeenCalledWith("local:p9");
  });
});