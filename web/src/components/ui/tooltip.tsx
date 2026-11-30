import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

export const TooltipProvider = TooltipPrimitive.Provider;

interface TipProps {
  label: string;
  side?: "top" | "right" | "bottom" | "left";
  sideOffset?: number;
  className?: string;
  children: ReactNode;
}

/**
 * Compact dark-glass Radix tooltip for icon-only buttons.
 * Uses `asChild` so the wrapped button stays the direct trigger with no extra wrapper DOM.
 */
export function Tip({ label, side = "top", sideOffset = 6, className, children }: TipProps) {
  if (!label) return <>{children}</>;
  return (
    <TooltipPrimitive.Root>
      <TooltipPrimitive.Trigger asChild>{children}</TooltipPrimitive.Trigger>
      <TooltipPrimitive.Portal>
        <TooltipPrimitive.Content
          side={side}
          sideOffset={sideOffset}
          className={cn(
            "z-50 select-none rounded-md border border-white/12 bg-zinc-900/95 px-2.5 py-1 text-[11.5px] font-medium text-white shadow-xl backdrop-blur-md",
            "data-[state=delayed-open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=delayed-open]:fade-in-0",
            className,
          )}
        >
          {label}
        </TooltipPrimitive.Content>
      </TooltipPrimitive.Portal>
    </TooltipPrimitive.Root>
  );
}
