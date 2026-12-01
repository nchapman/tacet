// @vitest-environment jsdom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TrackRowActions } from "@/components/TrackRowActions";
import { TooltipProvider } from "@/components/ui/tooltip";

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

const render = (node: ReactNode) => act(() => root.render(<TooltipProvider>{node}</TooltipProvider>));

describe("TrackRowActions", () => {
  it("invokes Radio, Play Next, and Add to Queue callbacks and stops propagation when configured", async () => {
    const parentClick = vi.fn();
    const onPlayNext = vi.fn();
    const onAddToQueue = vi.fn();
    const onStartRadio = vi.fn();

    await render(
      // biome-ignore lint/a11y/useKeyWithClickEvents: test wrapper for propagation
      // biome-ignore lint/a11y/noStaticElementInteractions: test wrapper for propagation
      <div onClick={parentClick}>
        <TrackRowActions
          trackId="tr-42"
          trackTitle="Nardis"
          onPlayNext={onPlayNext}
          onAddToQueue={onAddToQueue}
          onStartRadio={onStartRadio}
          stopPropagation
        />
      </div>,
    );

    await act(() => {
      container.querySelector<HTMLButtonElement>('button[aria-label="Start Song Radio from Nardis"]')!.click();
      container.querySelector<HTMLButtonElement>('button[aria-label="Play Nardis next"]')!.click();
      container.querySelector<HTMLButtonElement>('button[aria-label="Add Nardis to queue"]')!.click();
    });

    expect(onStartRadio).toHaveBeenCalledWith("track", "tr-42");
    expect(onPlayNext).toHaveBeenCalledTimes(1);
    expect(onAddToQueue).toHaveBeenCalledTimes(1);
    expect(parentClick).not.toHaveBeenCalled();
  });

  it("omits the Radio button when onStartRadio is not provided", async () => {
    await render(
      <TrackRowActions
        trackId="tr-42"
        trackTitle="Nardis"
        onPlayNext={vi.fn()}
        onAddToQueue={vi.fn()}
      />,
    );

    expect(container.querySelector('button[aria-label^="Start Song Radio"]')).toBeNull();
    expect(container.querySelectorAll("button")).toHaveLength(2);
  });
});
