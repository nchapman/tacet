// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RecommendStatus, SimilarMode } from "@/api/types";
import { useSimilarQuery } from "@/hooks/useSimilarQuery";
import { setDebugMode } from "@/lib/debugMode";
import { queryKeys } from "@/lib/query";

let root: Root;
let container: HTMLDivElement;
let queryClient: QueryClient;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  window.localStorage.clear();
  setDebugMode(false);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  queryClient.clear();
  setDebugMode(false);
  window.localStorage.clear();
  vi.unstubAllGlobals();
});

async function renderWithQuery(node: ReactNode) {
  await act(async () => {
    root.render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>);
  });
  await act(async () => {
    await new Promise((r) => setTimeout(r, 0));
  });
}

function seedRecStatus(loaded: boolean, clusters = 0) {
  const status: RecommendStatus = {
    enabled: loaded,
    variant: "lite",
    approxSizeMb: 400,
    bundleReady: loaded,
    loaded,
    loading: false,
    downloading: false,
    hasVibe: loaded,
    hasAcarec: loaded,
    modelVersion: "v1",
    tasteProfile:
      clusters > 0
        ? {
            itemCount: clusters * 10,
            clusters: Array.from({ length: clusters }, () => ({
              weight: 1 / clusters,
              itemCount: 10,
              topGenres: ["Jazz"],
            })),
          }
        : undefined,
  };
  queryClient.setQueryData(queryKeys.recommendations.status, status);
}

interface MockResp {
  items: string[];
  availableModes?: SimilarMode[];
}

describe("useSimilarQuery", () => {
  it("picks personalized when taste clusters exist and smart when model is off", async () => {
    const calls: Array<{ seed: string; mode: SimilarMode }> = [];
    let latest: ReturnType<typeof useSimilarQuery<MockResp>> | null = null;

    function Harness({ seed }: { seed: string }) {
      latest = useSimilarQuery<MockResp>({
        seedKey: seed,
        queryKeyForMode: (mode) => ["test-similar", seed, mode],
        queryFn: async (mode) => {
          calls.push({ seed, mode });
          return { items: [`${seed}:${mode}`], availableModes: ["personalized", "smart", "sonic"] };
        },
        enabled: true,
        staleTime: 60_000,
        matchesPlaceholderSeed: (k) => k[1] === seed,
      });
      return null;
    }

    seedRecStatus(true, 2);
    await renderWithQuery(<Harness seed="album-1" />);
    expect(calls).toEqual([{ seed: "album-1", mode: "personalized" }]);
    expect(latest!.effectiveMode).toBe("personalized");
    expect(latest!.isDefaultMode).toBe(true);
    expect(latest!.isBlendedMode).toBe(true);

    // Turning recommendations off switches default to smart on a new seed.
    seedRecStatus(false, 0);
    await renderWithQuery(<Harness seed="album-2" />);
    expect(calls.at(-1)).toEqual({ seed: "album-2", mode: "smart" });
    expect(latest!.effectiveMode).toBe("smart");
  });

  it("resets mode synchronously on seedKey change without dispatching a stale-mode query", async () => {
    seedRecStatus(true, 1);
    setDebugMode(true);
    const calls: Array<{ seed: string; mode: SimilarMode }> = [];
    let latest: ReturnType<typeof useSimilarQuery<MockResp>> | null = null;

    function Harness({ seed }: { seed: string }) {
      latest = useSimilarQuery<MockResp>({
        seedKey: seed,
        queryKeyForMode: (mode) => ["test-similar", seed, mode],
        queryFn: async (mode) => {
          calls.push({ seed, mode });
          return { items: [`${seed}:${mode}`], availableModes: ["personalized", "smart", "sonic"] };
        },
        enabled: true,
        staleTime: 60_000,
        matchesPlaceholderSeed: (k) => k[1] === seed,
      });
      return null;
    }

    await renderWithQuery(<Harness seed="artist-a" />);
    await act(async () => {
      latest!.setMode("sonic");
    });
    expect(calls).toEqual([
      { seed: "artist-a", mode: "personalized" },
      { seed: "artist-a", mode: "sonic" },
    ]);
    expect(latest!.effectiveMode).toBe("sonic");

    // Switching to artist-b must NOT fire an extra query for ("artist-b", "sonic").
    await renderWithQuery(<Harness seed="artist-b" />);
    expect(calls).toEqual([
      { seed: "artist-a", mode: "personalized" },
      { seed: "artist-a", mode: "sonic" },
      { seed: "artist-b", mode: "personalized" },
    ]);
    expect(latest!.effectiveMode).toBe("personalized");
  });

  it("distinguishes isDefaultMode (availableModes[0]) from isBlendedMode and clamps unavailable modes", async () => {
    seedRecStatus(false, 0);
    setDebugMode(true);
    let latest: ReturnType<typeof useSimilarQuery<MockResp>> | null = null;

    function Harness({ availableModes }: { availableModes: SimilarMode[] }) {
      latest = useSimilarQuery<MockResp>({
        seedKey: "album-x",
        queryKeyForMode: (mode) => ["test-similar", "album-x", mode],
        queryFn: async (mode) => ({ items: [mode], availableModes }),
        enabled: true,
        staleTime: 60_000,
        matchesPlaceholderSeed: (k) => k[1] === "album-x",
      });
      return null;
    }

    // Server only exposes sonic (neither personalized nor smart).
    await renderWithQuery(<Harness availableModes={["sonic"]} />);
    expect(latest!.effectiveMode).toBe("sonic");
    expect(latest!.isDefaultMode).toBe(true);
    expect(latest!.isBlendedMode).toBe(false);

    // Turning off Developer mode resets any user override back to default immediately,
    // while still clamping to server-reported availableModes (["sonic"]) when smart isn't offered.
    await act(async () => {
      latest!.setMode("qobuz");
    });
    await act(async () => {
      setDebugMode(false);
    });
    await act(async () => {
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(latest!.mode).toBe("sonic");
    expect(latest!.effectiveMode).toBe("sonic");
    expect(latest!.debugMode).toBe(false);
  });

  it("treats smart as default while availableModes is still pending and model is off", async () => {
    seedRecStatus(false, 0);
    let latest: ReturnType<typeof useSimilarQuery<MockResp>> | null = null;

    function Harness() {
      latest = useSimilarQuery<MockResp>({
        seedKey: "album-pending",
        queryKeyForMode: (mode) => ["test-similar", "album-pending", mode],
        queryFn: () => new Promise<MockResp>(() => {}),
        enabled: true,
        staleTime: 60_000,
        matchesPlaceholderSeed: (k) => k[1] === "album-pending",
      });
      return null;
    }

    await renderWithQuery(<Harness />);
    expect(latest!.effectiveMode).toBe("smart");
    expect(latest!.isDefaultMode).toBe(true);
  });
});
