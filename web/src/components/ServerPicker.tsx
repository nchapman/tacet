import { useEffect, useState } from "react";
import type { TacetClient } from "@/api/client";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { desktop } from "@/lib/platform";
import { connectToServer, rememberedServer, rememberServer } from "@/lib/serverConnection";

export function ServerPicker({ onConnect }: { onConnect: (client: TacetClient) => void }) {
  const [url, setUrl] = useState(rememberedServer);
  const [attempt, setAttempt] = useState<string | null>(url || null);
  const [error, setError] = useState("");

  useEffect(() => {
    if (attempt === null) return;
    const controller = new AbortController();
    void connectToServer(attempt, controller.signal).then(({ baseUrl, client }) => {
      if (controller.signal.aborted) return;
      rememberServer(baseUrl);
      onConnect(client);
    }).catch((err: unknown) => {
      if (controller.signal.aborted) return;
      setError(err instanceof Error ? err.message : "Connection failed.");
      setAttempt(null);
    });
    return () => controller.abort();
  }, [attempt, onConnect]);

  return (
    <main className="grid min-h-full place-items-center p-6">
      <form className="w-full max-w-sm space-y-4" onSubmit={(event) => {
        event.preventDefault();
        setError("");
        setAttempt(url);
      }}>
        <h1 className="text-2xl font-bold">Connect to Tacet</h1>
        <p className="text-sm text-muted-foreground">Enter the address you use to open your music server in a browser.</p>
        <label className="block space-y-2 text-sm">
          <span>Server URL</span>
          <Input type="url" required placeholder="http://nas.local:4320" value={url} disabled={attempt !== null}
            onChange={(event) => setUrl(event.target.value)} />
        </label>
        {error && (
          <div role="alert" className="space-y-2 text-sm text-red-300">
            <p>{error}</p>
            <p>Check that the server address opens in your browser.</p>
            {desktop && !import.meta.env.DEV ? (
              <p>Older servers may need an update to accept desktop connections.</p>
            ) : (
              <p>For a separately hosted client, set the server’s <code>TACET_CORS_ORIGIN</code> to <code>{window.location.origin}</code>.</p>
            )}
          </div>
        )}
        <Button type="submit" disabled={attempt !== null}>{attempt === null ? "Connect" : "Connecting…"}</Button>
      </form>
    </main>
  );
}
