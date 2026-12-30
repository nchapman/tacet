import { useQuery, useQueryClient } from "@tanstack/react-query";
import { tacetClient } from "@/api/client";
import type { QueueSource } from "@/api/types";
import { mixDetailQueryOptions } from "@/lib/prefetch";

/** Share one capability check across cards and the detail page, scoped to the connected server. */
export function useMixQueueSource(mixId: string) {
  const client = useQueryClient();
  const options = {
    queryKey: ["server", tacetClient.resolveUrl("/api/v1/info")],
    queryFn: ({ signal }: { signal: AbortSignal }) => tacetClient.info({ signal }),
    staleTime: 5 * 60_000,
    retry: false,
  };
  const info = useQuery(options);
  const getSource = async (previewIds?: string[]): Promise<QueueSource | null> => {
    // A click during the initial check should join it, not start a detail request.
    const server = info.isPending ? await client.ensureQueryData(options).catch(() => null) : info.data;
    if (server?.capabilities?.mixQueueSource === true) return { type: "mix", mixId };
    const trackIds = previewIds ?? (await client.ensureQueryData(mixDetailQueryOptions(mixId))).tracks.map(t => t.id);
    return trackIds.length ? { type: "tracks", trackIds } : null;
  };
  return { getSource, needsPreview: !info.isPending && info.data?.capabilities?.mixQueueSource !== true };
}
