/// <reference types="vite/client" />
import "@fontsource-variable/geist";
import "@fontsource-variable/geist-mono";
import { PersistQueryClientProvider } from "@tanstack/react-query-persist-client";
import { StrictMode, useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { App } from "./App";
import { selectTacetClient, TacetClient } from "./api/client";
import { ServerPicker } from "./components/ServerPicker";
import { WindowTitlebar } from "./components/WindowTitlebar";
import type { ConnectionStatus } from "./hooks/useTacet";
import { stopNativeAudio } from "./lib/nativeAudio";
import { queryClient, QUERY_PERSIST_STORAGE_KEY, queryPersistOptions } from "./lib/query";
import {
  initialServer,
  normalizeTailscaleUrl,
  rememberedServer,
  rememberedTailscaleServer,
  rememberServer,
  resolveReachableServer,
} from "./lib/serverConnection";
import { createServerFailoverController, type ServerFailoverController } from "./lib/serverFailover";
import { windowChrome } from "./lib/windowChrome";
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

interface TacetRootProps {
  initialActiveUrl: string;
  primaryUrl: string;
  tailscaleUrl: string | null;
  onChangeServer?: () => void;
}

function TacetRoot({ initialActiveUrl, primaryUrl, tailscaleUrl, onChangeServer }: TacetRootProps) {
  const [activeUrl, setActiveUrl] = useState(initialActiveUrl);
  const controllerRef = useRef<ServerFailoverController | null>(null);

  useEffect(() => {
    if (!tailscaleUrl || !primaryUrl || tailscaleUrl === primaryUrl) {
      controllerRef.current = null;
      return;
    }

    const controller = createServerFailoverController({
      primaryUrl,
      tailscaleUrl,
      initialActiveUrl: activeUrl,
      onSwitchUrl: (nextUrl) => {
        selectTacetClient(new TacetClient({ baseUrl: nextUrl }));
        setActiveUrl(nextUrl);
        void queryClient.invalidateQueries();
      },
    });
    controllerRef.current = controller;
    return () => {
      controller.stop();
      if (controllerRef.current === controller) {
        controllerRef.current = null;
      }
    };
    // Mount controller once per primary/tailscale pair; activeUrl updates flow via setActiveUrl.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [primaryUrl, tailscaleUrl]);

  useEffect(() => {
    controllerRef.current?.setActiveUrl(activeUrl);
  }, [activeUrl]);

  const handleConnectionChange = useCallback((status: ConnectionStatus) => {
    controllerRef.current?.setConnection(status);
  }, []);

  const handlePlaybackActiveChange = useCallback((playing: boolean) => {
    controllerRef.current?.setPlaybackActive(playing);
  }, []);

  const handleChangeServer = useCallback(() => {
    controllerRef.current?.stop();
    controllerRef.current = null;
    onChangeServer?.();
  }, [onChangeServer]);

  return (
    <App
      key={activeUrl}
      onChangeServer={onChangeServer ? handleChangeServer : undefined}
      onConnectionChange={handleConnectionChange}
      onPlaybackActiveChange={handlePlaybackActiveChange}
    />
  );
}

function startApp(
  client: TacetClient,
  options: { primaryUrl: string; tailscaleUrl: string | null; onChangeServer?: () => void },
) {
  selectTacetClient(client);
  const initialActiveUrl = client.resolveUrl("/").replace(/\/+$/, "");
  root.render(
    <StrictMode>
      <PersistQueryClientProvider client={queryClient} persistOptions={queryPersistOptions}>
        <BrowserRouter>
          <TacetRoot
            initialActiveUrl={initialActiveUrl}
            primaryUrl={options.primaryUrl}
            tailscaleUrl={options.tailscaleUrl}
            onChangeServer={options.onChangeServer}
          />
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
    renderStartup(
      <ServerPicker
        onConnect={(client) => {
          const primaryUrl = rememberedServer().replace(/\/+$/, "") || client.resolveUrl("/").replace(/\/+$/, "");
          const tailscaleUrl = normalizeTailscaleUrl(rememberedTailscaleServer());
          startApp(client, {
            primaryUrl,
            tailscaleUrl: tailscaleUrl && tailscaleUrl !== primaryUrl ? tailscaleUrl : null,
            onChangeServer: changeServer,
          });
        }}
      />,
    );
  } else if (startup.remembered && startup.tailscaleUrl) {
    // Prefer local/LAN and seamlessly fall back to the server's Tailscale URL when away from home.
    void resolveReachableServer(startup.baseUrl, startup.tailscaleUrl).then((resolvedUrl) => {
      startApp(new TacetClient({ baseUrl: resolvedUrl }), {
        primaryUrl: startup.baseUrl,
        tailscaleUrl: startup.tailscaleUrl,
        onChangeServer: changeServer,
      });
    });
  } else {
    startApp(new TacetClient({ baseUrl: startup.baseUrl }), {
      primaryUrl: startup.baseUrl,
      tailscaleUrl: startup.tailscaleUrl,
      onChangeServer: startup.remembered ? changeServer : undefined,
    });
  }
} catch (err) {
  renderStartup(
    <div className="flex min-h-full items-center justify-center px-6 pt-16 pb-8 text-sm text-rose-200">
      <p role="alert">Invalid Tacet server configuration: {String(err)}</p>
    </div>,
  );
}
