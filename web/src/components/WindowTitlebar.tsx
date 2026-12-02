import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { WindowChrome } from "@/lib/windowChrome";
import { startDragOnMouseDown } from "@/lib/draggableWindow";

// The frame owns window operations; the React app supplies the useful space between them.
export function WindowTitlebar({ chrome, leading }: {
  chrome: WindowChrome; leading?: ReactNode;
}) {
  // The drag handle is the whole top band. Leave presses on interactive controls (window
  // buttons, page-header chips/selects, queue actions) to the app instead of starting a drag.
  const dragSkip = (e: MouseEvent) =>
    e.target instanceof Element &&
    e.target.closest(
      "button, a, input, select, textarea, label, [role='button'], [role='link'], [role='tab'], [role='menuitem'], [role='checkbox'], [role='radio'], [role='switch'], [contenteditable='true'], [data-tauri-drag-region]",
    ) != null;
  const dragRef = useRef<HTMLElement | null>(null);
  useEffect(() => {
    return dragRef.current ? startDragOnMouseDown(dragRef.current, dragSkip) : undefined;
  }, [chrome.style]);

  return (
    <header aria-label="Window titlebar" className="window-titlebar" ref={dragRef}>
      <div className="flex items-center gap-1 px-2 lg:w-60 lg:pr-3" style={chrome.style === "traffic-lights" ? { paddingLeft: 84 } : undefined}>
        {leading}
      </div>
      <div className="flex h-full items-center justify-end">
        {chrome.style === "window-buttons" && <WindowButtons chrome={chrome} />}
      </div>
    </header>
  );
}

function WindowButtons({ chrome }: { chrome: Extract<WindowChrome, { style: "window-buttons" }> }) {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    let revision = 0;
    const sync = () => {
      const request = ++revision;
      void chrome.isMaximized().then(value => { if (request === revision) setMaximized(value); }).catch(console.error);
    };
    sync();
    window.addEventListener("resize", sync);
    return () => { revision++; window.removeEventListener("resize", sync); };
  }, [chrome]);
  const toggleLabel = maximized ? "Restore window" : "Maximize window";
  return (
    <div className="window-buttons flex h-full">
      <button aria-label="Minimize window" title="Minimize window" onClick={() => void chrome.minimize().catch(console.error)}><Minus /></button>
      <button aria-label={toggleLabel} title={toggleLabel} onClick={() => void chrome.toggleMaximize().catch(console.error)}>{maximized ? <Copy /> : <Square />}</button>
      <button aria-label="Close window" title="Close window" className="close-window" onClick={() => void chrome.close().catch(console.error)}><X /></button>
    </div>
  );
}
