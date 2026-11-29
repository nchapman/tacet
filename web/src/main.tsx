/// <reference types="vite/client" />
import "@fontsource-variable/geist";
import "@fontsource-variable/geist-mono";
import { PersistQueryClientProvider } from "@tanstack/react-query-persist-client";
import { StrictMode, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { App } from "./App";
import { selectTacetClient, TacetClient } from "./api/client";
import { ServerPicker } from "./components/ServerPicker";
import { WindowTitlebar } from "./components/WindowTitlebar";
import { windowChrome } from "./lib/windowChrome";
import { stopNativeAudio } from "./lib/nativeAudio";
import { queryClient, QUERY_PERSIST_STORAGE_KEY, queryPersistOptions } from "./lib/query";
import { initialServer, rememberServer, resolveReachableServer } from "./lib/serverConnection";
import "./styles/global.css";

const root = createRoot(document.getElementById("root")!);

function changeServer() {
  rememberServer(null);
  void stopNativeAudio().catch(() => {});
  queryClient.clear();
  try {
    localStorage.removeItem(QUERY_PERSIST_STORAGE_KEY);
  } catch {
    // Ignore storage errors; reload still resets in-memory queries.
  }
  // Start a fresh session so cached queries and player commands cannot cross servers.
  window.location.replace("/");
}

function startApp(client: TacetClient, onChangeServer?: () => void) {
  selectTacetClient(client);
  root.render(
    <StrictMode>
      <PersistQueryClientProvider client={queryClient} persistOptions={queryPersistOptions}>
        <BrowserRouter>
          <App onChangeServer={onChangeServer} />
        </BrowserRouter>
      </PersistQueryClientProvider>
    </StrictMode>,
  );
}

function renderStartup(content: ReactNode) {
  root.render(
    <StrictMode>
      <div className="relative h-dvh overflow-hidden bg-[#09090b]">
        {windowChrome && (
          <div className="absolute inset-x-0 top-0 z-60">
            <WindowTitlebar chrome={windowChrome} />
          </div>
        )}
        <div className="h-full overflow-y-auto">{content}</div>
      </div>
    </StrictMode>,
  );
}

try {
  const startup = initialServer(import.meta.env.MODE, import.meta.env.VITE_TACET_SERVER_URL);
  if (startup === null) {
    renderStartup(<ServerPicker onConnect={(client) => startApp(client, changeServer)} />);
  } else if (startup.remembered && startup.tailscaleUrl) {
    // Prefer local/LAN and seamlessly fall back to the server's Tailscale URL when away from home.
    void resolveReachableServer(startup.baseUrl, startup.tailscaleUrl).then((resolvedUrl) => {
      startApp(new TacetClient({ baseUrl: resolvedUrl }), changeServer);
    });
  } else {
    startApp(new TacetClient({ baseUrl: startup.baseUrl }), startup.remembered ? changeServer : undefined);
  }
} catch (err) {
  renderStartup(
    <div className="flex min-h-full items-center justify-center px-6 pt-16 pb-8 text-sm text-rose-200">
      <p role="alert">Invalid Tacet server configuration: {String(err)}</p>
    </div>,
  );
}
