import { getCurrentWindow } from "@tauri-apps/api/window";

/**
 * Start dragging the window on a left-button mousedown.
 *
 * The overlay titlebar lives inside `.app-workspace-frame`, which is
 * `pointer-events: none`, so Tauri's `data-tauri-drag-region` handler can never
 * see the click target there (it hits the app content beneath instead).
 * Per-pane drag strips (Home header, artist rail) also scroll away. An explicit
 * `mousedown`→`startDragging()` listener on the always-on-screen overlay is the
 * documented manual alternative, works regardless of stacking context, and
 * covers every screen.
 *
 * @returns a cleanup function that removes the listener.
 */
export function startDragOnMouseDown(
  el: HTMLElement,
  /** Return true to skip dragging this click (e.g. a button, or macOS traffic lights). */
  skip?: (e: MouseEvent) => boolean,
): () => void {
  const win = getCurrentWindow();
  const handler = (e: MouseEvent) => {
    if (e.button !== 0) return; // left button only
    if (skip?.(e)) return;
    if (e.detail === 2) void win.toggleMaximize().catch(console.error);
    else void win.startDragging().catch(console.error);
  };
  el.addEventListener("mousedown", handler);
  return () => el.removeEventListener("mousedown", handler);
}
