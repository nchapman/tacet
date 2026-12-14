// @vitest-environment jsdom
import { focusManager, QueryClientProvider } from "@tanstack/react-query";
import { act, type ComponentProps, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PlayerBar } from "@/components/player/PlayerBar";
import { RadioHeart } from "@/components/player/RadioHeart";
import { TooltipProvider } from "@/components/ui/tooltip";
import { useRadioLibrary } from "@/hooks/useRadioLibrary";
import { createQueryClient, queryKeys } from "@/lib/query";

let root: Root;
let container: HTMLDivElement;
const client = createQueryClient();
const request = vi.fn<typeof fetch>();
const initial = { favorites: ["jazz"], recent: ["bbc"] };

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", request.mockReset());
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  client.clear();
  focusManager.setFocused(undefined);
  vi.unstubAllGlobals();
});

async function flush() {
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
}

async function render(node: ReactNode) {
  await act(() => root.render(<QueryClientProvider client={client}>{node}</QueryClientProvider>));
  await flush();
}

function Card({ enabled = true }) {
  const library = useRadioLibrary(enabled);
  return enabled ? <RadioHeart stationId="bbc" name="BBC" library={library} /> : null;
}

describe("radio favorites", () => {
  it("shares optimistic state across buttons, suppresses duplicate clicks, and accepts server history", async () => {
    await render(<Card enabled={false} />);
    expect(request).not.toHaveBeenCalled();
    const parentClick = vi.fn();
    let save!: (response: Response) => void;
    request.mockResolvedValueOnce(Response.json(initial))
      .mockReturnValueOnce(new Promise((resolve) => { save = resolve; }));
    await render(<div onClick={parentClick}><Card /><RadioHeart stationId="bbc" name="BBC" /></div>);
    expect(request).toHaveBeenCalledTimes(1);
    const [card, player] = container.querySelectorAll("button");
    expect(card.getAttribute("aria-pressed")).toBe("false");
    await act(() => { card.click(); player.click(); });
    await flush();
    expect(parentClick).not.toHaveBeenCalled();
    expect(request).toHaveBeenCalledTimes(2);
    expect(request).toHaveBeenLastCalledWith("/api/v1/radio/favorites/bbc", expect.objectContaining({ method: "PUT" }));
    expect(player.getAttribute("aria-pressed")).toBe("true");
    expect(player.getAttribute("aria-busy")).toBe("true");
    expect(player.querySelector("svg")?.getAttribute("fill")).toBe("currentColor");
    const updated = { favorites: ["bbc", "jazz"], recent: ["jazz", "bbc"] };
    await act(() => save(Response.json(updated)));
    await flush();
    expect(client.getQueryData(queryKeys.radio.library)).toEqual(updated);
    expect(player.getAttribute("aria-busy")).toBe("false");
    expect(card.getAttribute("aria-pressed")).toBe("true");
  });

  it("resolves a playing alias to the saved ID from the library alone", async () => {
    const station = { id: "jazz", name: "Jazz", aliases: ["rb-one", "rb-two"], countryCode: "", region: "", genres: [], languages: [] };
    const library = { favorites: ["rb-two"], recent: ["rb-one"], stations: [station] };
    request.mockResolvedValueOnce(Response.json(library))
      .mockResolvedValueOnce(Response.json({ favorites: [], recent: library.recent }));
    await render(<RadioHeart stationId="rb-one" name="Jazz" />);
    const heart = container.querySelector("button")!;
    expect(heart.getAttribute("aria-pressed")).toBe("true");
    await act(() => heart.click());
    await flush();
    expect(request.mock.calls.map(([url, init]) => [url, init?.method ?? "GET"])).toEqual([
      ["/api/v1/radio/library", "GET"], ["/api/v1/radio/favorites/rb-two", "DELETE"],
    ]);
    expect(client.getQueryData(queryKeys.radio.library)).toEqual({ ...library, favorites: [] });
    expect(heart.getAttribute("aria-pressed")).toBe("false");
  });

  it("refreshes an active library on focus even while the cached data is fresh", async () => {
    client.setQueryData(queryKeys.radio.library, initial);
    request.mockResolvedValueOnce(Response.json({ ...initial, favorites: ["bbc"] }));
    await render(<Card />);
    expect(request).not.toHaveBeenCalled();
    await act(() => { focusManager.setFocused(false); focusManager.setFocused(true); });
    await flush();
    expect(request).toHaveBeenCalledTimes(1);
    expect(container.querySelector("button")?.getAttribute("aria-pressed")).toBe("true");
  });

  it("restores a favorite after a failed removal and reports the error", async () => {
    client.setQueryData(queryKeys.radio.library, initial);
    request.mockResolvedValueOnce(new Response("No access", { status: 403 }))
      .mockResolvedValueOnce(Response.json(initial));
    await render(<RadioHeart stationId="jazz" name="Jazz FM" />);
    const heart = container.querySelector("button")!;
    await act(() => heart.click());
    await flush();
    expect(request.mock.calls[0][1]?.method).toBe("DELETE");
    expect(heart.getAttribute("aria-pressed")).toBe("true");
    expect(heart.querySelector('[role="alert"]')).not.toBeNull();
  });

  it("loads only for Internet Radio and shares the library when switching stations", async () => {
    const player = (id?: string) => {
      const props = {
        zones: [], groups: [], browserPlayer: { enabled: false }, getClockOffsetMs: () => 0,
        onStartRadio: vi.fn(),
        activeZone: {
          renderer: { name: "Speaker" }, queue: [], state: "playing", volume: 50,
          currentTrack: { source: id ? "radio" : "local", id: id ? `radio:${id}` : "local:1", title: id || "Song" },
        },
      } as unknown as ComponentProps<typeof PlayerBar>;
      return <MemoryRouter initialEntries={["/?player=1"]}><TooltipProvider><PlayerBar {...props} /></TooltipProvider></MemoryRouter>;
    };
    await render(player());
    expect(request).not.toHaveBeenCalled();
    request.mockResolvedValueOnce(Response.json(initial));
    await render(player("bbc"));
    expect(container.querySelectorAll('button[aria-label="Add bbc to favorites"]')).toHaveLength(3);
    expect(container.querySelector('[aria-label^="Start Song Radio"]')).toBeNull();
    await render(player("jazz"));
    expect(request).toHaveBeenCalledTimes(1);
    expect(container.querySelector('[role="dialog"] button[aria-label="Remove jazz from favorites"]')).not.toBeNull();
    expect(client.getQueryData(queryKeys.radio.library)).toEqual(initial);
  });
});
