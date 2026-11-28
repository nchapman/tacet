import { ChevronLeft, ChevronRight, Settings } from "lucide-react";
import { useLayoutEffect, useRef } from "react";
import { useLocation, useNavigate, useNavigationType } from "react-router";
import type { WindowChrome } from "@/lib/windowChrome";
import { WindowTitlebar } from "./WindowTitlebar";

export function AppTitlebar({ chrome }: { chrome: WindowChrome }) {
  const { pathname, search, key } = useLocation();
  const action = useNavigationType();
  const navigate = useNavigate();
  const params = new URLSearchParams(search);
  const player = params.get("player");
  const index = window.history.state?.idx ?? 0;
  // history.length can include pages from before Tacet; only traverse app entries.
  const furthest = useRef(index);
  useLayoutEffect(() => {
    furthest.current = action === "PUSH" ? index : Math.max(index, furthest.current);
  }, [key, action, index]);

  return (
    <div className="app-workspace-frame">
      <WindowTitlebar chrome={chrome} leading={player !== "1" && player !== "devices" && <>
        <button className="titlebar-action" aria-label="Go back" title="Go back" disabled={index <= 0} onClick={() => void navigate(-1)}><ChevronLeft /></button>
        <button className="titlebar-action" aria-label="Go forward" title="Go forward" disabled={action === "PUSH" || index >= furthest.current} onClick={() => void navigate(1)}><ChevronRight /></button>
        <button
          className="titlebar-action ml-auto"
          aria-label="Settings"
          aria-current={pathname === "/settings" ? "page" : undefined}
          title="Settings"
          onClick={() => { if (window.location.pathname !== "/settings") void navigate("/settings"); }}
        >
          <Settings />
        </button>
      </>} />
    </div>
  );
}
