import { useEffect, useState } from "react";
import { tacetClient } from "@/api/client";
import type { DirectoryStation, RadioDirectoryRequest } from "@/api/types";

const empty: DirectoryStation[] = [];

// Keep searches and location estimates out of the persisted query cache.
export function useRadioDirectory(request: RadioDirectoryRequest | null) {
  const [result, setResult] = useState<{
    request: RadioDirectoryRequest; stations: DirectoryStation[]; failed: boolean;
  }>();
  useEffect(() => {
    if (!request) return;
    const controller = new AbortController();
    const { signal } = controller;
    const timer = window.setTimeout(async () => {
      try {
        const { stations } = await tacetClient.getRadioDirectory(request, { signal });
        if (!signal.aborted) setResult({ request, stations, failed: false });
      } catch {
        if (!signal.aborted) setResult({ request, stations: [], failed: true });
      }
    }, "query" in request ? 300 : 0);
    return () => { window.clearTimeout(timer); controller.abort(); };
  }, [request]);
  if (result?.request === request) return { ...result, loading: false };
  return { stations: empty, failed: false, loading: !!request };
}
