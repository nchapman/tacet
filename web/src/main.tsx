/// <reference types="vite/client" />
import "@fontsource-variable/geist";
import "@fontsource-variable/geist-mono";
import { PersistQueryClientProvider } from "@tanstack/react-query-persist-client";
import { StrictMode, useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { App } from "./App";
import { selectTacetClient, tacetClient, TacetClient } from "./api/client";
import { ServerPicker } from "./components/ServerPicker";
import { WindowTitlebar } from "./components/WindowTitlebar";
import type { ConnectionStatus } from "./hooks/useTacet";
import { isDailyHomeQuery, resetHome } from "./lib/home";
import { stopNativeAudio } from "./lib/nativeAudio";
import { queryClient, QUERY_PERSIST_STORAGE_KEY, queryPersistOptions } from "./lib/query";
import {
  accountScope,
  verifyServerScope,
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

// Reboot rather than re-key a live QueryClient: even a late mutation or a
// throttled persistence write then belongs exclusively to the old namespace.
function restartSession() {
  queryClient.clear();
  root.render(null);
  window.location.reload();
}

interface TacetRootProps {
  scope: Awaited<ReturnType<typeof verifyServerScope>>;
  initialActiveUrl: string;
  primaryUrl: string;
  tailscaleUrl: string | null;
  onChangeServer?: () => void;
}

function TacetRoot({ scope, initialActiveUrl, primaryUrl, tailscaleUrl, onChangeServer }: TacetRootProps) {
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
        const next = new TacetClient({ baseUrl: nextUrl });
        void verifyServerScope(next).then(verified => {
          if (controllerRef.current !== controller) return;
          if (verified.buster !== scope.buster) return restartSession();
          void queryClient.cancelQueries();
          selectTacetClient(next);
          // Failover remounts the SSE hook, bypassing its reconnect callback.
          resetHome(queryClient);
          setActiveUrl(nextUrl);
          void queryClient.invalidateQueries({ predicate: q => !isDailyHomeQuery(q) });
        }).catch(() => {
          if (controllerRef.current === controller) restartSession();
        });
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

  const reconnecting = useRef(false);
  const handleConnectionChange = useCallback((status: ConnectionStatus) => {
    controllerRef.current?.setConnection(status);
    if (status === "reconnecting") reconnecting.current = true;
    if (status !== "live" || !reconnecting.current) return;
    reconnecting.current = false;
    const current = tacetClient;
    void verifyServerScope(current).then(verified => {
      if (tacetClient !== current) return;
      if (verified.buster !== scope.buster) return restartSession();
      void queryClient.invalidateQueries({ predicate: q => !isDailyHomeQuery(q) });
    }).catch(() => {
      if (tacetClient === current) restartSession();
    });
  }, [scope]);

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
      onAccountStatus={status => {
        if (accountScope(status) !== scope.account) restartSession();
      }}
      onChangeServer={onChangeServer ? handleChangeServer : undefined}
      onConnectionChange={handleConnectionChange}
      onPlaybackActiveChange={handlePlaybackActiveChange}
    />
  );
}

async function startApp(
  client: TacetClient,
  options: { primaryUrl: string; tailscaleUrl: string | null; onChangeServer?: () => void },
) {
  let scope: TacetRootProps["scope"];
  try {
    scope = await verifyServerScope(client);
  } catch (error) {
    renderStartup(
      <div className="flex min-h-full items-center justify-center gap-4 text-sm text-rose-200">
        <p role="alert">{String(error)}</p>
        <button onClick={() => window.location.reload()}>Retry</button>
        {options.onChangeServer && <button onClick={options.onChangeServer}>Change server</button>}
      </div>,
    );
    return;
  }
  selectTacetClient(client);
  const persistOptions = {
    ...queryPersistOptions,
    buster: scope.buster,
    // An origin can be reassigned. Without a durable server ID use memory only.
  };
  const initialActiveUrl = client.resolveUrl("/").replace(/\/+$/, "");
  root.render(
    <StrictMode>
      <PersistQueryClientProvider client={queryClient} persistOptions={persistOptions}>
        <BrowserRouter>
          <TacetRoot
            scope={scope}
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
