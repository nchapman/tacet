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
import { initialServer, rememberServer } from "./lib/serverConnection";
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
          <div className="app-workspace-frame">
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
  } else {
    startApp(new TacetClient({ baseUrl: startup.baseUrl }), startup.remembered ? changeServer : undefined);
  }
} catch (err) {
  renderStartup(<p role="alert">Invalid Tacet server configuration: {String(err)}</p>);
}
