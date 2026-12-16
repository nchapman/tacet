import { Loader2, Radio } from "lucide-react";
import type { RadioSeedKind, RadioStartOptions } from "@/api/types";
import { Button } from "@/components/ui/button";
import { Tip } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

export function radioSeedKey(kind: RadioSeedKind, id: string, keySuffix?: string): string {
  return keySuffix ? `${kind}:${id}:${keySuffix}` : `${kind}:${id}`;
}

/** Matches the top-level library labels: Artists, Albums, Songs. */
export function radioKindLabel(kind: RadioSeedKind): string {
  return kind === "album" ? "Album Radio" : kind === "artist" ? "Artist Radio" : "Song Radio";
}

interface RadioIconButtonProps {
  kind: RadioSeedKind;
  seedId: string;
  label: string;
  title?: string;
  onStartRadio?: (kind: RadioSeedKind, id: string, options?: RadioStartOptions) => void;
  radioOptions?: RadioStartOptions;
  radioLoadingKey?: string | null;
  /** Keep hover-revealed row icons visible while this button's own spinner is active. */
  hoverReveal?: "none" | "sm" | "md";
  /**
   * - `row`: bare hover-revealed icon button for track rows and shelf headers
   * - `toolbar`: shadcn ghost icon-sm Button (PlayerBar)
   * - `circle`: circular secondary glass button for heroes and album cards
   */
  variant?: "row" | "toolbar" | "circle";
  /** Size for `circle` variant (`sm` = 32px, `md` = 36px). */
  size?: "sm" | "md";
  stopPropagation?: boolean;
  className?: string;
}

/** Compact icon-only Radio trigger for track rows, section headers, heroes, cards, and the player bar. */
export function RadioIconButton({
  kind,
  seedId,
  label,
  title,
  onStartRadio,
  radioOptions,
  radioLoadingKey,
  hoverReveal = "none",
  variant = "row",
  size = "md",
  stopPropagation = false,
  className,
}: RadioIconButtonProps) {
  if (!onStartRadio || !seedId) return null;
  const tooltip = title ?? `Start ${radioKindLabel(kind)}`;
  const spinning = radioLoadingKey === radioSeedKey(kind, seedId, radioOptions?.keySuffix);

  const trigger = (e: React.MouseEvent) => {
    if (stopPropagation) e.stopPropagation();
    if (radioOptions) {
      onStartRadio(kind, seedId, radioOptions);
    } else {
      onStartRadio(kind, seedId);
    }
  };

  if (variant === "circle") {
    const dimClass = size === "sm" ? "h-8 w-8" : "h-9 w-9";
    const iconClass = size === "sm" ? "h-3.5 w-3.5" : "h-4 w-4";
    return (
      <Tip label={tooltip}>
        <Button
          type="button"
          variant="secondary"
          size="icon"
          disabled={Boolean(radioLoadingKey)}
          onClick={trigger}
          aria-label={label}
          className={cn("rounded-full shrink-0", dimClass, className)}
        >
          {spinning ? <Loader2 className={cn(iconClass, "animate-spin")} /> : <Radio className={iconClass} />}
        </Button>
      </Tip>
    );
  }

  if (variant === "toolbar") {
    return (
      <Tip label={tooltip}>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          disabled={Boolean(radioLoadingKey)}
          onClick={trigger}
          aria-label={label}
          className={className}
        >
          {spinning ? <Loader2 className="h-4 w-4 animate-spin" /> : <Radio className="h-4 w-4" />}
        </Button>
      </Tip>
    );
  }

  const revealClass = spinning
    ? "opacity-100 text-foreground"
    : hoverReveal === "sm"
      ? "sm:opacity-0 sm:group-hover:opacity-100 sm:focus-visible:opacity-100"
      : hoverReveal === "md"
        ? "md:opacity-0 md:group-hover:opacity-100 md:focus-visible:opacity-100"
        : "";

  return (
    <Tip label={tooltip}>
      <button
        type="button"
        disabled={Boolean(radioLoadingKey)}
        aria-label={label}
        onClick={trigger}
        className={cn(
          "rounded-full p-1.5 text-muted-foreground hover:bg-white/10 hover:text-foreground transition-colors cursor-pointer disabled:cursor-default",
          revealClass,
        )}
      >
        {spinning ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Radio className="h-3.5 w-3.5" />}
      </button>
    </Tip>
  );
}
