import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

interface SettingsCardProps {
  children: ReactNode;
  className?: string;
}

/** Shared outer card container for every section on the Settings page. */
export function SettingsCard({ children, className }: SettingsCardProps) {
  return (
    <section className={cn("rounded-2xl border border-white/[0.08] bg-white/[0.025] p-5 space-y-4", className)}>
      {children}
    </section>
  );
}

interface SettingsSectionHeaderProps {
  icon: ReactNode;
  iconClassName?: string;
  title: string;
  subtitle: ReactNode;
  truncateSubtitle?: boolean;
  wrap?: boolean;
  action?: ReactNode;
}

/** Standard icon + title/subtitle + right-aligned action header used across Settings cards. */
export function SettingsSectionHeader({
  icon,
  iconClassName = "bg-white/[0.06] text-white/80 border-white/[0.12]",
  title,
  subtitle,
  truncateSubtitle = false,
  wrap = true,
  action,
}: SettingsSectionHeaderProps) {
  return (
    <div className={cn("flex items-center justify-between", wrap ? "flex-wrap gap-3" : "gap-4")}>
      <div className="flex min-w-0 items-center gap-3">
        <div className={cn("flex h-10 w-10 shrink-0 items-center justify-center rounded-xl border", iconClassName)}>
          {icon}
        </div>
        <div className="min-w-0">
          <h2 className="text-base font-semibold text-white">{title}</h2>
          <p className={cn("text-xs text-muted-foreground", truncateSubtitle && "truncate")}>{subtitle}</p>
        </div>
      </div>
      {action}
    </div>
  );
}
