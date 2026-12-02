import { getCurrentWindow } from "@tauri-apps/api/window";

/**
 * Start dragging the window on a left-button mousedown anywhere in the titlebar band.
 *
 * The overlay titlebar is `pointer-events: none` so interactive controls underneath it (page
 * headers, queue buttons) still receive clicks. A document-level listener therefore sees the
 * real click target: if the press lands in the titlebar's vertical band on a non-interactive
 * spot we start a native window drag; presses on controls are left alone. This covers the whole
 * top of the window regardless of stacking context or which pane is scrolled where.
 *
 * @param band element whose bounding box defines the draggable top strip (the titlebar).
 * @param skip return true to leave this click to the app (e.g. a button or link).
 * @returns a cleanup function that removes the listener.
 */
export function startDragOnMouseDown(
  band: HTMLElement,
  skip?: (e: MouseEvent) => boolean,
): () => void {
  const win = getCurrentWindow();
  const handler = (e: MouseEvent) => {
    if (e.button !== 0) return; // left button only
    const rect = band.getBoundingClientRect();
    if (e.clientY < rect.top || e.clientY > rect.bottom) return; // outside the titlebar band
    if (skip?.(e)) return;
    if (e.detail === 2) void win.toggleMaximize().catch(console.error);
    else void win.startDragging().catch(console.error);
  };
  document.addEventListener("mousedown", handler);
  return () => document.removeEventListener("mousedown", handler);
}
