export type TrackSource = "local" | "qobuz" | (string & {});
export type SourceType = "local" | "remote";
export type StreamMode = "direct" | "relay";
export type QobuzQuality = "mp3_320" | "flac_16_44" | "flac_24_96" | "flac_24_192";
export type PlaybackState = "idle" | "playing" | "paused" | "buffering" | "stopped";
export type QueuePosition = "end" | "next";
export type TransportAction = "play" | "pause" | "stop" | "next" | "prev";

export interface APIErrorBody {
  code: string;
  message: string;
  retryable: boolean;
  details?: Record<string, unknown>;
}

export interface ServerInfo {
  name: string;
  version: string;
  apiVersion: number;
  contractRevision: number;
  hostname?: string;
  serverId?: string;
  tailscaleUrl?: string;
  capabilities: {
    localLibrary: boolean;
    qobuz: boolean;
    gena: boolean;
    mixQueueSource?: boolean;
    recentlyPlayed?: boolean;
    home?: boolean;
    unifiedSearch?: boolean;
    trackSuggestions?: boolean;
    groups?: boolean;
    radioCatalog?: boolean;
  };
}

export type AudioQuality = "opus_96" | "opus_128" | "opus_160" | "opus_256" | "original" | "wav";

export interface Settings {
  streamMode: StreamMode;
  qobuzMaxQuality: QobuzQuality;
  transcodeAvailable?: boolean;
  libraryWatchEnabled?: boolean;
  libraryScanIntervalMin?: number;
}

export interface ProviderSyncStatus {
  provider: string;
  sourceType: SourceType;
  connected: boolean;
  syncing: boolean;
  albums: number;
  tracks: number;
  lastSyncAt?: string;
  lastError?: string;
}

export interface LibraryStatus {
  configured: boolean;
  scanning: boolean;
  tracks: number;
  albums: number;
  localTracks?: number;
  localAlbums?: number;
  remoteTracks?: number;
  remoteAlbums?: number;
  missingTracks?: number;
  missingAlbums?: number;
  providers?: ProviderSyncStatus[];
  etag: string;
}

export interface Track {
  id: string;
  source: TrackSource;
  sourceType?: SourceType;
  provider?: string;
  externalId?: string;
  title: string;
  artist: string;
  albumArtist?: string;
  album: string;
  albumId?: string;
  genre?: string;
  trackNumber?: number;
  discNumber?: number;
  year?: number;
  durationSec: number;
  sampleRate?: number;
  bitDepth?: number;
  channels?: number;
  mime: string;
  ext: string;
  size?: number;
  artworkUrl?: string;
  artworkColors?: string[];
  isrc?: string;
  playCount?: number;
  lastPlayedAt?: string;
  addedAt?: string;
  loved?: boolean;
  available?: boolean;
  inLibrary?: boolean;
  savedIndividually?: boolean;
  explicit?: boolean;
}

export interface AlbumVersion {
  id: string;
  source: TrackSource;
  sourceType: SourceType;
  provider: string;
  title: string;
  year?: number;
  trackCount: number;
  primaryFormat?: string;
  maxSampleRate?: number;
  maxBitDepth?: number;
  isPrimary: boolean;
  available: boolean;
}

export interface AlbumCredit {
  name: string;
  roles: string[];
}

export interface Album {
  id: string;
  source: TrackSource;
  sourceType?: SourceType;
  provider?: string;
  externalId?: string;
  title: string;
  artist: string;
  genre?: string;
  label?: string;
  description?: string;
  copyright?: string;
  releaseDate?: string;
  awards?: string[];
  bookletUrl?: string;
  credits?: AlbumCredit[];
  year?: number;
  trackCount: number;
  durationSec?: number;
  artworkUrl?: string;
  primaryFormat?: string;
  maxSampleRate?: number;
  maxBitDepth?: number;
  versionGroupId?: string;
  versionCount?: number;
  isPrimary?: boolean;
  isPartial?: boolean;
  playCount?: number;
  addedAt?: string;
  available?: boolean;
  inLibrary?: boolean;
  tracks?: Track[];
  versions?: AlbumVersion[];
}

export interface ArtistSummary {
  name: string;
  albumCount: number;
  trackCount: number;
  artworkUrl?: string;
  providers: string[];
}

export interface TopSearchResult {
  type: "artist" | "album" | "track";
  score: number;
  artist?: ArtistSummary;
  album?: Album;
  track?: Track;
}

export interface LibrarySearchResult {
  query: string;
  topResult?: TopSearchResult;
  artists: ArtistSummary[];
  albums: Album[];
  tracks: Track[];
  playlists?: PlaylistSummary[];
}

export interface GenreSummary {
  name: string;
  albumCount: number;
  trackCount: number;
}

export interface HeavyRotationAlbum extends Album {
  recentPlays: number;
  lastPlayed?: string;
}

/** Server-local edition. Absent on older v2 servers. */
export interface HomeEdition {
  homeScope?: string;
  homeDate?: string;
  homeExpiresAt?: string;
}

/** GET /api/v2/daily-picks — one daily-rotating personalized album row. */
export interface DailyPicksResponse extends HomeEdition {
  /** Server-local date (YYYY-MM-DD) the picks were generated for. */
  date: string;
  items: Album[];
  signals: string[];
}

/** One mix on the day's shelf: a playlist-shaped artifact built from an artist seed. */
export interface MixSummary {
  /** Stable per-day id: `<generator>:<date>:<n>`. */
  id: string;
  /** Generator that produced the mix ("daily"). */
  source: string;
  /** 1-based position in the day's shelf. */
  mixNumber: number;
  artistName: string;
  artworkUrl?: string;
}

/** GET /api/v2/mixes — the day's mix shelf. */
export interface MixesResponse extends HomeEdition {
  date: string;
  mixes: MixSummary[];
}

/** GET /api/v2/releases/for-you and /api/v2/releases/popular — Qobuz release feeds
 *  filtered through the user's taste. */
export interface RecentReleasesResponse extends HomeEdition {
  items: Album[];
  /** RFC 3339 timestamp of the last rebuild; empty until the first build. */
  updatedAt: string;
}

/** GET /api/v2/mixes/:id — a mix materialized into its tracklist. */
export interface MixDetail extends MixSummary {
  tracks: Track[];
}

/** One row of GET /api/v2/library/history (a single logged play). */
export interface PlayHistoryEntry {
  id: number;
  trackId: string;
  albumId?: string;
  provider: string;
  title: string;
  artist: string;
  albumArtist?: string;
  album?: string;
  genre?: string;
  isrc?: string;
  artworkUrl?: string;
  zoneId: string;
  sourceContext: string;
  startedAt: string;
  playedAt: string;
  listenedSec: number;
  durationSec: number;
  outcome: "completed" | "skipped" | "partial";
}

export interface LibraryAlbumsQuery {
  q?: string;
  source?: "all" | "local" | "remote";
  provider?: string;
  artist?: string;
  genre?: string;
  sort?: "artist" | "title" | "year" | "added" | "plays";
  groupVersions?: boolean;
  limit?: number;
  offset?: number;
}

export interface LibraryTracksQuery {
  q?: string;
  source?: "all" | "local" | "remote";
  provider?: string;
  artist?: string;
  albumId?: string;
  album?: string;
  genre?: string;
  sort?: "album" | "title" | "artist" | "year" | "added" | "plays" | "duration" | "quality";
  dir?: "asc" | "desc";
  limit?: number;
  offset?: number;
}

export interface LibraryArtistsQuery {
  q?: string;
  source?: "all" | "local" | "remote";
  provider?: string;
  genre?: string;
  limit?: number;
  offset?: number;
}

export interface RendererInfo {
  id: string;
  kind?: "upnp" | "openhome" | "cast" | "player" | string;
  name: string;
  manufacturer?: string;
  model?: string;
  location: string;
  host: string;
  hasVolume: boolean;
  supportsSetNext: boolean;
  supportsSeek: boolean;
  supportsEvents: boolean;
  supportsQueue?: boolean;
  sinkProtocols?: string[];
  /** Capability extension profile detected on top of the base protocol (e.g. "linkplay"). */
  vendorProtocol?: string;
  /** OpenHome Songcast: device exposes a Sender service and can lead a group. */
  songcastSender?: boolean;
  /** OpenHome Songcast: device exposes a Receiver service and can follow a leader. */
  songcastReceiver?: boolean;
}

export interface QueueItem {
  itemId: string;
  track: Track;
}

export type RepeatMode = "off" | "all" | "one";

export interface ZoneSnapshot {
  zoneId: string;
  renderer: RendererInfo;
  revision: number;
  state: PlaybackState;
  positionSec: number;
  positionUpdatedAt: string;
  durationSec: number;
  volume: number;
  muted: boolean;
  queue: QueueItem[];
  currentIndex: number;
  currentItemId?: string;
  currentTrack?: Track;
  audioQuality?: AudioQuality;
  activeQuality?: AudioQuality;
  radioStreamTrace?: string;
  shuffle?: boolean;
  repeat?: RepeatMode;
  gaplessArmed: boolean;
  eventsActive: boolean;
  deviceIdentity?: string;
  icon?: string;
  // Raw overrides (distinct from the effective `renderer.name` / `icon`): null/absent
  // means "no override, derived". The edit panel seeds from these to avoid pinning a
  // derived value as a permanent override on an unrelated save.
  nameOverride?: string | null;
  iconOverride?: string | null;
  private?: boolean;
}

/** Grouping technology. Songcast is the only family tacet orchestrates end-to-end. */
export type GroupTechnology = "songcast";

/**
 * One member of a multi-room group. `zoneId` is the live zone used for control;
 * `deviceIdentity` is a stable key that survives zone-projection swaps.
 */
export interface GroupMember {
  zoneId: string;
  deviceIdentity: string;
  name: string;
  leader: boolean;
}

/** A persisted multi-room group: one leader zone plus Songcast followers. */
export interface Group {
  id: string;
  name: string;
  technology: GroupTechnology;
  leaderZoneId: string;
  members: GroupMember[];
}

export interface GroupsResponse {
  groups: Group[];
}

export interface GroupResponse {
  /** Omitted when the leader became hidden during the mutation. */
  group?: Group;
  groups: Group[];
}

export interface CreateGroupRequest {
  memberZoneIds: string[];
  leaderZoneId?: string;
  name?: string;
}

/** A renderer the user added by URL. Listed whether or not it is currently reachable. */
export interface SavedRenderer {
  url: string;
  /** Zone id when connected right now, else null. */
  zoneId: string | null;
}

export interface SavedRenderersResponse {
  savedRenderers: SavedRenderer[];
}

/** In-place membership edit; the group keeps its id. Removing the last follower dissolves it. */
export interface PatchGroupRequest {
  addZoneIds?: string[];
  removeZoneIds?: string[];
  name?: string;
}

export const DEVICE_ICONS = [
  "speaker",
  "tv",
  "desktop",
  "laptop",
  "phone",
  "cast",
  "home",
  "wifi",
  "group",
] as const;
export type DeviceIcon = (typeof DEVICE_ICONS)[number];

export interface DeviceSettings {
  id: string;
  hidden: boolean;
  private: boolean;
  name?: string | null;
  icon?: string | null;
  audioQuality?: string | null;
  lastSeen: number;
  updatedAt: number;
}

export interface HiddenDevice extends DeviceSettings {
  /** Resolved by the server; absent on older servers. */
  displayName?: string;
}

// Partial update: omit a field to leave it unchanged; null clears name/icon/quality.
export interface UpdateDeviceRequest {
  hidden?: boolean;
  private?: boolean;
  name?: string | null;
  icon?: string | null;
  audioQuality?: string | null;
}

export type QueueSource =
  | { type: "album"; albumId: string }
  | { type: "playlist"; playlistId: string }
  | { type: "qobuzPlaylist"; playlistId: number; snapshotRevision: string }
  | { type: "mix"; mixId: string }
  | { type: "tracks"; trackIds: string[] }
  | { type: "radio"; stationId: string };

export interface PlaylistTrackInput {
  trackId: string;
  title?: string;
  artist?: string;
  album?: string;
  albumId?: string;
  durationSec?: number;
  artworkUrl?: string;
  isrc?: string;
}

export interface PlaylistSummary {
  id: string;
  source: string;
  /** Numeric Qobuz playlist id when this row mirrors a Qobuz playlist (synced or imported). */
  externalId?: string;
  isReadOnly: boolean;
  name: string;
  description?: string;
  artworkUrl?: string;
  mosaicArtworkUrls: string[];
  trackCount: number;
  durationSec: number;
  createdAt: string;
  updatedAt: string;
  lastPlayedAt?: string;
}

export interface PlaylistItem {
  id: string;
  position: number;
  trackId: string;
  addedAt: string;
  available: boolean;
  notSynced?: boolean;
  track: Track;
}

export interface PlaylistDetail extends PlaylistSummary {
  items: PlaylistItem[];
}

export interface PlaylistsResponse {
  playlists: PlaylistSummary[];
  total: number;
}

export interface PlaylistAddTracksResponse {
  playlist: PlaylistDetail;
  added: number;
  skipped: number;
  localOnly?: number;
}

export interface SyncPlaylistsResponse {
  synced: number;
  playlists: PlaylistSummary[];
  total: number;
  /** Set when the remote fetch failed; locally stored playlists are still returned. */
  error?: string | null;
}

export interface PlaylistSuggestionsResponse {
  tracks: Track[];
  sourceCounts: Record<string, number>;
  signalsUsed: string[];
}

export interface PlaylistsUpdatedEvent {
  playlistId: string;
  deleted?: boolean;
}

export interface ZonesResponse {
  zones: ZoneSnapshot[];
}

export interface DiscoverZonesResponse {
  discovered: number;
  zones: ZoneSnapshot[];
}

export interface ConnectZoneResponse {
  zone: ZoneSnapshot;
  zones: ZoneSnapshot[];
  savedRenderers?: SavedRenderer[];
}

export interface TransferResult {
  zone: ZoneSnapshot;
  fromZoneId: string;
  toZoneId: string;
  /** False when the previous device did not go silent after the transfer. */
  sourceStopped?: boolean;
  /**
   * True when the source was deliberately left untouched because it changed during
   * the transfer (advanced to a newer track, queue edited, or playback started on the
   * device itself). Not an error; `sourceStopped` is false.
   */
  sourceMovedOn?: boolean;
}

export interface PagedResponse<T> {
  items: T[];
  total: number;
  limit: number;
  offset: number;
}

export interface QobuzStatus {
  configured: boolean;
  /** Non-empty for a configured provider, even when signed out. */
  cacheEpoch: string;
  authGen?: number;
  authenticated: boolean;
  userName?: string;
  subscription?: string;
  maxFormatId: number;
  maxQuality: QobuzQuality;
}

export interface QobuzArtist {
  id: number;
  name: string;
  artworkUrl?: string;
  albumsCount?: number;
  biography?: string;
}

export interface QobuzArtistDetail {
  artist: QobuzArtist;
  albums: Album[];
  tracks?: Track[];
  similarArtists?: QobuzArtist[];
}

export interface QobuzSearchResult {
  artists: QobuzArtist[];
  tracks: Track[];
  albums: Album[];
  playlists?: QobuzPlaylistSummary[];
}

/** A public playlist from the Qobuz catalog (playlist/search). */
export interface QobuzPlaylistSummary {
  playlistId: number;
  name: string;
  description?: string;
  artworkUrl?: string;
  trackCount: number;
}

/** Read-only detail of a public Qobuz playlist (GET /qobuz/playlists/{id}). */
export interface RemotePlaylistDetail {
  snapshotRevision: string;
  playlistId: number;
  name: string;
  description?: string;
  artworkUrl?: string;
  trackCount: number;
  remote: true;
  items: (PlaylistTrackInput & { available: boolean })[];
}

export interface RegisterPlayerRequest {
  playerId?: string;
  name: string;
  /** OS hostname from the desktop app's Tauri hostname() command; browsers omit it. */
  hostname?: string;
  model?: string;
  manufacturer?: string;
  codecs?: string[];
  hasVolume?: boolean;
  supportsSetNext?: boolean;
  supportsSeek?: boolean;
  preferRelativeMedia?: boolean;
  qobuzDelivery?: QobuzDelivery;
  gracePeriodSec?: number;
}

export interface UpdatePlayerRequest {
  name?: string;
  model?: string;
  manufacturer?: string;
  codecs?: string[];
  hasVolume?: boolean;
  supportsSetNext?: boolean;
  supportsSeek?: boolean;
  preferRelativeMedia?: boolean;
  qobuzDelivery?: QobuzDelivery;
  gracePeriodSec?: number;
}

export interface PlayerRegistration {
  zoneId: string;
  token: string;
  renderer: RendererInfo;
}

export interface PlayerMediaPayload {
  id: string;
  url: string;
  title: string;
  artist: string;
  album: string;
  artworkUrl?: string;
  mime: string;
  durationSec: number;
  sampleRate?: number;
  bitDepth?: number;
  seekable?: boolean;
  transcoded?: boolean;
}

export interface PlayerCommand {
  id: string;
  type: "set_uri" | "set_next_uri" | "play" | "pause" | "stop" | "seek" | "set_volume" | "set_mute";
  media?: PlayerMediaPayload;
  positionSec?: number;
  volume?: number;
  muted?: boolean;
}

export interface PlayerStateReport extends PlayerStateUpdate {
  streamId: number;
}

export interface PlayerStateUpdate {
  cmdId?: string;
  ok?: boolean;
  errorCode?: string;
  errorMessage?: string;
  state?: PlaybackState;
  positionSec?: number;
  durationSec?: number;
  trackUri?: string;
  volume?: number;
  muted?: boolean;
}

export interface QobuzLoginRequest {
  authToken?: string;
  email?: string;
  password?: string;
  appId?: string;
  appSecret?: string;
}

// Split SSE event payloads
export interface SnapshotEvent {
  serverTime?: string;
  zones: ZoneSnapshot[];
  settings: Settings;
  qobuz: QobuzStatus;
  library: LibraryStatus;
  enrichment?: EnrichmentStatus | null;
  recommendations?: RecommendStatus | null;
  groups?: Group[];
}

export type QobuzDelivery = "auto" | "force" | "direct";

export interface PlaybackEvent {
  zoneId: string;
  revision: number;
  state: PlaybackState;
  positionSec: number;
  positionUpdatedAt: string;
  serverTime?: string;
  durationSec: number;
  currentIndex: number;
  currentItemId?: string;
  currentTrack?: Track;
  audioQuality?: AudioQuality;
  activeQuality?: AudioQuality;
  radioStreamTrace?: string;
  shuffle?: boolean;
  repeat?: RepeatMode;
  gaplessArmed: boolean;
  eventsActive: boolean;
}

export interface VolumeEvent {
  zoneId: string;
  revision: number;
  volume: number;
  muted: boolean;
}

export interface QueueEvent {
  zoneId: string;
  revision: number;
  currentIndex: number;
  currentItemId?: string;
  currentTrack?: Track;
  items: QueueItem[];
}

export interface ZoneErrorEvent {
  id: string;
  zoneId: string;
  error: APIErrorBody;
  occurredAt: string;
}

export interface ZonesUpdatedEvent {
  zones: ZoneSnapshot[];
}

export interface GroupsUpdatedEvent {
  groups: Group[];
}

export interface DiscoverGenre {
  id: number;
  name: string;
}

export interface DiscoverShelf {
  slug: string;
  title: string;
  subtitle?: string;
  items: Album[];
  hasMore: boolean;
}

export interface DiscoverFeed {
  connected: boolean;
  genres: DiscoverGenre[];
  shelves: DiscoverShelf[];
}

export interface DiscoverShelfPage {
  slug: string;
  title: string;
  subtitle?: string;
  items: Album[];
  hasMore: boolean;
  total?: number;
  offset: number;
  nextOffset?: number;
  limit: number;
}

export interface RadioStreamFacts {
  delivery: "direct" | "playlist" | "hls";
  codec?: string;
  profile?: string;
  bitrateKbps?: number;
  bitrateSource?: "icy-br" | "measured";
  sampleRate?: number;
  channels?: number;
}

export interface RadioStation {
  id: string;
  name: string;
  description?: string;
  countryCode: string;
  region: string;
  genres: string[];
  languages: string[];
  networkId?: string;
  artworkUrl?: string;
  artworkColors?: string[];
  homepage?: string;
  aliases: string[];
}

export interface RadioCollection {
  id: string;
  name: string;
  description: string;
  stationCount: number;
}

export interface RadioFilters {
  genres: string[];
  countries: string[];
  languages: string[];
}

export interface RadioHomeResponse {
  stationCount: number;
  featured: RadioStation[];
  world: RadioStation[];
  collections: RadioCollection[];
  filters: RadioFilters;
  popularGenres: string[];
}

interface RadioPageQuery {
  includeDirectory?: boolean;
  offset?: number;
  limit?: number;
}

export interface RadioStationsQuery extends RadioPageQuery {
  q?: string;
  collection?: string;
  genre?: string;
  country?: string;
  language?: string;
  sort?: "relevance" | "asc" | "desc";
}

type RadioCoordinates = { lat: number; lon: number };
export type RadioNearbyQuery = RadioPageQuery & (
  | (RadioCoordinates & { country?: never; region?: never })
  | ({ country: string; region?: string } & (RadioCoordinates | { lat?: never; lon?: never }))
);

export interface RadioPage {
  stations: RadioStation[];
  total: number;
  offset: number;
  limit: number;
  directoryUnavailable: boolean;
}

export interface RadioStationsResponse extends RadioPage {
  collection?: RadioCollection;
  filters: RadioFilters;
}

export interface RadioNearbyResponse extends RadioPage {
  level: "nearby" | "region" | "country" | "none";
  maxDistanceKm?: number;
}

export interface RadioLibrary {
  stations?: RadioStation[];
  favorites: string[];
  recent: string[];
}

export type RadioSeedKind = "track" | "album" | "artist";
export type RadioScope = "all" | "local";

export interface RadioStartOptions {
  candidateAlbumIds?: string[];
  candidateArtistIds?: string[];
  keySuffix?: string;
}

export interface StartRadioRequest {
  kind: RadioSeedKind;
  id: string;
  limit?: number;
  scope?: RadioScope;
  candidateAlbumIds?: string[];
  candidateArtistIds?: string[];
}

export interface RadioStationSummary {
  seedKind: RadioSeedKind;
  seedLabel: string;
  seedTrackId?: string;
  trackCount: number;
  sourceCounts: Record<string, number>;
}

export type RecommendBundleVariant = "mini" | "lite" | "full";

export interface RecommendDownloadProgress {
  currentFile: string;
  completedFiles: number;
  totalFiles: number;
  downloadedBytes: number;
  totalBytes: number;
}

export interface TasteClusterSummary {
  weight: number;
  itemCount: number;
  topGenres: string[];
}

export interface TasteProfileSummary {
  itemCount: number;
  clusters: TasteClusterSummary[];
}

export interface RecommendStatus {
  enabled: boolean;
  variant: RecommendBundleVariant;
  approxSizeMb: number;
  bundleReady: boolean;
  loaded: boolean;
  loading: boolean;
  downloading: boolean;
  hasVibe: boolean;
  hasAcarec: boolean;
  modelVersion?: string;
  downloadProgress?: RecommendDownloadProgress;
  tasteProfile?: TasteProfileSummary;
  lastError?: string;
}

export interface UnifiedArtistItem {
  name: string;
  qobuzId?: number;
  artworkUrl?: string;
  inLibrary: boolean;
  albumCount: number;
  trackCount: number;
  score: number;
  sources: string[];
}

export interface UnifiedTrackItem {
  track: Track;
  score: number;
  sources: string[];
}

export type SimilarMode = "personalized" | "smart" | "qobuz";

export interface UnifiedAlbumsResponse {
  items: Album[];
  signals?: string[];
  availableModes?: SimilarMode[];
}

export interface UnifiedArtistsResponse {
  items: UnifiedArtistItem[];
  signals?: string[];
  availableModes?: SimilarMode[];
}

export interface TrackSuggestions {
  tracks: Track[];
  effectiveMode: SimilarMode;
  availableModes: SimilarMode[];
  fallback: boolean;
}

export interface UnifiedTracksResponse {
  items: UnifiedTrackItem[];
  signals?: string[];
  availableModes?: SimilarMode[];
}

export interface StartRadioResponse {
  zone: ZoneSnapshot;
  station: RadioStationSummary;
}

export interface RadioPreviewResponse {
  seedKind: RadioSeedKind;
  seedLabel: string;
  seedTrackId?: string;
  tracks: Track[];
  sourceCounts: Record<string, number>;
}

export interface EnrichmentStatus {
  enabled: boolean;
  running: boolean;
  totalAlbums: number;
  matchedAlbums: number;
  partialAlbums: number;
  unmatchedAlbums: number;
  failedAlbums: number;
  pendingAlbums: number;
  lastRunAt?: string | null;
  lastError?: string | null;
}
