import { Code2 } from "lucide-react";
import { useState } from "react";
import type { LibraryStatus, QobuzStatus, StreamMode, ZoneSnapshot } from "@/api/types";
import { LocalAudioOutputSection, ServerAndUpdatesSection } from "@/components/settings/DesktopSettingsSection";
import { LibrarySettingsSection } from "@/components/settings/LibrarySettingsSection";
import { PlaybackDevicesSection } from "@/components/settings/PlaybackDevicesSection";
import { QobuzSettingsSection } from "@/components/settings/QobuzSettingsSection";
import { RecommendationsSettingsSection } from "@/components/settings/RecommendationsSettingsSection";
import { SettingsCard, SettingsSectionHeader } from "@/components/settings/SettingsSection";
import { PageBody, PageHeader } from "@/components/ui/PageHeader";
import { Switch } from "@/components/ui/switch";
import type { NativePlayerController } from "@/hooks/useNativePlayer";
import { useDebugMode } from "@/lib/debugMode";

interface SettingsViewProps {
  onChangeServer?: () => void;
  nativePlayer?: NativePlayerController;
  libraryStatus: LibraryStatus | null;
  qobuzStatus: QobuzStatus | null;
  streamMode: StreamMode;
  libraryWatchEnabled: boolean;
  libraryScanIntervalMin: number;
  groupVersions: boolean;
  discoverGenreIds: number[];
  zones: ZoneSnapshot[];
  discovering: boolean;
  localZoneIds?: string[];
  /** Server transcode capability (ffmpeg), threaded into PlaybackDevicesSection. */
  transcodeAvailable: boolean;
  onStreamModeChange: (mode: StreamMode) => void;
  onLibraryWatchChange: (enabled: boolean) => void;
  onLibraryScanIntervalChange: (minutes: number) => void;
  onGroupVersionsChange: (enabled: boolean) => void;
  onDiscoverGenreIdsChange: (ids: number[]) => void;
  onQobuzStatusChange: (status: QobuzStatus) => void;
  onDiscover: () => void;
  onOpenConnect: () => void;
  onGoToQobuz: () => void;
  onNotify?: (title: string, detail?: string) => void;
}

export function SettingsView({
  onChangeServer,
  nativePlayer,
  libraryStatus,
  qobuzStatus,
  streamMode,
  libraryWatchEnabled,
  libraryScanIntervalMin,
  groupVersions,
  discoverGenreIds,
  zones,
  discovering,
  localZoneIds,
  transcodeAvailable,
  onStreamModeChange,
  onLibraryWatchChange,
  onLibraryScanIntervalChange,
  onGroupVersionsChange,
  onDiscoverGenreIdsChange,
  onQobuzStatusChange,
  onDiscover,
  onOpenConnect,
  onGoToQobuz,
  onNotify,
}: SettingsViewProps) {
  const [debugMode, setDebugMode] = useDebugMode();
  const [errMsg, setErrMsg] = useState("");

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader>
        <div className="w-full max-w-3xl">
          <h1 className="text-xl sm:text-2xl font-bold tracking-tight text-white">Settings</h1>
        </div>
      </PageHeader>

      <PageBody>
        <div className="max-w-3xl px-4 sm:px-8 pt-6 space-y-6">
          {errMsg && (
            <div role="alert" className="rounded-xl border border-red-500/30 bg-red-950/50 px-4 py-2.5 text-sm text-red-200">
              {errMsg}
            </div>
          )}

          <ServerAndUpdatesSection onChangeServer={onChangeServer} onError={setErrMsg} />

          <LibrarySettingsSection
            libraryStatus={libraryStatus}
            qobuzStatus={qobuzStatus}
            libraryWatchEnabled={libraryWatchEnabled}
            libraryScanIntervalMin={libraryScanIntervalMin}
            groupVersions={groupVersions}
            onLibraryWatchChange={onLibraryWatchChange}
            onLibraryScanIntervalChange={onLibraryScanIntervalChange}
            onGroupVersionsChange={onGroupVersionsChange}
            onError={setErrMsg}
          />

          <RecommendationsSettingsSection onNotify={onNotify} onError={setErrMsg} />

          <QobuzSettingsSection
            libraryStatus={libraryStatus}
            qobuzStatus={qobuzStatus}
            streamMode={streamMode}
            discoverGenreIds={discoverGenreIds}
            onStreamModeChange={onStreamModeChange}
            onDiscoverGenreIdsChange={onDiscoverGenreIdsChange}
            onQobuzStatusChange={onQobuzStatusChange}
            onGoToQobuz={onGoToQobuz}
            onNotify={onNotify}
            onError={setErrMsg}
          />

          <LocalAudioOutputSection nativePlayer={nativePlayer} />

          <PlaybackDevicesSection
            zones={zones}
            discovering={discovering}
            localZoneIds={localZoneIds}
            transcodeAvailable={transcodeAvailable}
            onDiscover={onDiscover}
            onOpenConnect={onOpenConnect}
          />

          <SettingsCard className="space-y-0">
            <SettingsSectionHeader
              icon={<Code2 className="h-5 w-5" />}
              iconClassName="bg-white/[0.06] text-white/75 border-white/[0.12]"
              title="Developer mode"
              subtitle="Show diagnostic and debugging controls across the app."
              wrap={false}
              action={
                <Switch
                  aria-label="Developer mode"
                  checked={debugMode}
                  onCheckedChange={setDebugMode}
                />
              }
            />
          </SettingsCard>
        </div>
      </PageBody>
    </div>
  );
}
