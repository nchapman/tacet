// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Album } from "@/api/types";
import { PagedAlbumShelf } from "./PagedAlbumShelf";

const albums: Album[] = Array.from({ length: 14 }, (_, i) => ({
  id: String(i), title: `Album ${i}`, artist: "Artist", trackCount: 1, source: "local",
}));
let host: HTMLDivElement;
let root: Root;
const onOpenAlbum = vi.fn();
const onPlay = vi.fn();

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(() => root.unmount());
  host.remove();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

function render(count = albums.length, key = "all") {
  return act(() => root.render(<MemoryRouter><PagedAlbumShelf scope={key} title="Albums" icon={null}
    tabs={<button>Library</button>} albums={albums.slice(0, count)} onOpenAlbum={onOpenAlbum} onPlay={onPlay} /></MemoryRouter>));
}
function visible() {
  return Array.from(host.querySelectorAll('[aria-label^="Play Album "]'), el => Number(el.getAttribute("aria-label")!.slice(11)));
}
function button(label: string) {
  return host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
}

it("pages through local albums without losing button focus and forwards album actions", async () => {
  await render();
  expect(visible()).toEqual([0, 1, 2, 3, 4, 5]);
  const prev = button("Previous page of Albums");
  const next = button("Next page of Albums");
  expect(prev.getAttribute("aria-disabled")).toBe("true");
  next.focus();
  await act(() => next.click());
  expect(visible()).toEqual([6, 7, 8, 9, 10, 11]);
  await act(() => next.click());
  expect(next.getAttribute("aria-disabled")).toBe("true");
  expect(document.activeElement).toBe(next);
  await act(() => next.click());
  expect(visible()).toEqual([12, 13]);
  button("Open Album 13 by Artist").click();
  button("Play Album 13").click();
  expect(onOpenAlbum).toHaveBeenCalledWith(albums[13]);
  expect(onPlay).toHaveBeenCalledWith({ type: "album", albumId: "13" }, 0);
  await act(() => prev.click());
  expect(visible()[0]).toBe(6);
  await render(14, "library");
  expect(visible()[0]).toBe(0);
});

it("reflows around the current album when the CSS grid column count changes", async () => {
  await render();
  await act(() => button("Next page of Albums").click());
  const grid = host.querySelector<HTMLElement>(".grid")!;
  for (const count of [2, 3, 4, 6]) {
    grid.style.gridTemplateColumns = Array(count).fill("100px").join(" ");
    await act(() => { window.dispatchEvent(new Event("resize")); });
    expect(visible()).toHaveLength(count);
    expect(visible()).toContain(6);
  }
});

it("clamps after a shrink and hides both arrows for single or empty pages", async () => {
  await render();
  await act(() => button("Next page of Albums").click());
  await act(() => button("Next page of Albums").click());
  await render(8);
  expect(visible()).toEqual([6, 7]);
  await render(14);
  expect(visible()[0]).toBe(6);
  for (const count of [6, 0]) {
    await render(count);
    expect(visible()).toHaveLength(count);
    expect(button("Previous page of Albums")).toBeNull();
    expect(button("Next page of Albums")).toBeNull();
  }
});
