import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Radio } from "lucide-react";
import type { MixSummary, QueueSource } from "@/api/types";
import { MixCard } from "@/components/MixCard";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { fetchShelf, useHomeManifest } from "./useHome";
import { queryKeys } from "@/lib/query";

interface MixesViewProps {
  session: string | null;
  onOpenMix: (mix: MixSummary) => void;
  onPlay?: (source: QueueSource, startIndex?: number) => void;
}

/** The day's mix shelf as a standalone page; the daily generator feeds it. */
export function MixesView({ session, onOpenMix, onPlay }: MixesViewProps) {
  const client = useQueryClient();
  const { data, scope, mixesEnabled } = useHomeManifest(session);
  const mixesQuery = useQuery({
    queryKey: queryKeys.mixes.list(scope),
    enabled: mixesEnabled,
    queryFn: ({ signal }) => fetchShelf(client, "/api/v2/mixes", data!, signal),
  });

  const mixes = mixesEnabled && !mixesQuery.error ? mixesQuery.data?.mixes ?? [] : [];

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageBody>
        <PageHeader variant="scroll">
          <div className="mx-auto w-full max-w-7xl">
            <h1 className="flex items-center gap-2 text-xl font-bold tracking-tight text-white sm:text-2xl">
              <Radio className="h-5 w-5 text-emerald-400" />
              Mixes
            </h1>
          </div>
        </PageHeader>
        <div className="mx-auto w-full max-w-7xl px-4 pb-16 sm:px-6">
          {mixes.length === 0 ? (
            <p className="mt-8 text-sm text-muted-foreground">
              {!data || (mixesEnabled && mixesQuery.isPending)
                ? "Building today's mixes…"
                : "No mixes available yet — they need a few plays and some library albums."}
            </p>
          ) : (
            <div className="mt-4 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
              {mixes.map((mix) => (
                <MixCard scope={scope} key={mix.id} mix={mix} onOpenMix={onOpenMix} onPlay={onPlay} />
              ))}
            </div>
          )}
        </div>
      </PageBody>
    </div>
  );
}