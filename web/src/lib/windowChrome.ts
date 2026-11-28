import { getCurrentWindow } from "@tauri-apps/api/window";
import { desktop } from "./platform";

type TitlebarStyle = "traffic-lights" | "window-buttons";
declare global {
  interface Window { readonly __TACET_TITLEBAR__?: TitlebarStyle }
}

export type WindowChrome = { style: "traffic-lights" } | {
  style: "window-buttons";
  minimize(): Promise<void>;
  toggleMaximize(): Promise<void>;
  isMaximized(): Promise<boolean>;
  close(): Promise<void>;
};

function getWindowChrome(): WindowChrome | undefined {
  if (!desktop) return;
  switch (window.__TACET_TITLEBAR__) {
    case "traffic-lights": return { style: "traffic-lights" };
    case "window-buttons": {
      const win = getCurrentWindow();
      return {
        style: "window-buttons",
        minimize: () => win.minimize(),
        toggleMaximize: () => win.toggleMaximize(),
        isMaximized: () => win.isMaximized(),
        close: () => win.close(),
      };
    }
  }
}

// Absent in a browser (and in a host using the stock OS frame).
export const windowChrome = getWindowChrome();
