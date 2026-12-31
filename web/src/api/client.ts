import { EventSource as FetchEventSource } from "eventsource";
import type {
  APIErrorBody,
  Album,
  ArtistSummary,
  AudioQuality,
  ConnectZoneResponse,
  RepeatMode,
  DiscoverFeed,
  DiscoverShelfPage,
  DiscoverZonesResponse,
  EnrichmentStatus,
  GenreSummary,
  DailyPicksResponse,
  HeavyRotationAlbum,
  MixDetail,
  MixesResponse,
  PlayHistoryEntry,
  LibraryAlbumsQuery,
  LibraryArtistsQuery,
  LibrarySearchResult,
  LibraryStatus,
  LibraryTracksQuery,
  PagedResponse,
  PlaybackEvent,
  PlayerCommand,
  PlayerRegistration,
  PlayerStateReport,
  QobuzArtist,
  QobuzArtistDetail,
  QobuzLoginRequest,
  QobuzQuality,
  QobuzSearchResult,
  QobuzStatus,
  QueueEvent,
  QueuePosition,
  QueueSource,
  RadioHomeResponse,
  RadioNearbyQuery,
  RadioNearbyResponse,
  RadioStation,
  RadioStationsQuery,
  RadioStationsResponse,
  RadioLibrary,
  RadioStreamFacts,
  RadioPreviewResponse,
  RecommendBundleVariant,
  RecommendStatus,
  SimilarMode,
  RegisterPlayerRequest,
  ServerInfo,
  PlaylistAddTracksResponse,
  PlaylistDetail,
  PlaylistsResponse,
  PlaylistSuggestionsResponse,
  PlaylistsUpdatedEvent,
  PlaylistTrackInput,
  RecentReleasesResponse,
  RemotePlaylistDetail,
  Settings,
  DeviceSettings,
  HiddenDevice,
  UpdateDeviceRequest,
  SnapshotEvent,
  StartRadioRequest,
  StartRadioResponse,
  StreamMode,
  SyncPlaylistsResponse,
  Track,
  TransferResult,
  TransportAction,
  UnifiedAlbumsResponse,
  UnifiedArtistsResponse,
  TrackSuggestions,
  UnifiedTracksResponse,
  UpdatePlayerRequest,
  VolumeEvent,
  ZoneErrorEvent,
  ZoneSnapshot,
  ZonesResponse,
  ZonesUpdatedEvent,
  CreateGroupRequest,
  PatchGroupRequest,
  SavedRenderer,
  SavedRenderersResponse,
  GroupsResponse,
  GroupResponse,
  GroupsUpdatedEvent,
} from "./types";

export class TacetAPIError extends Error {
  readonly status: number;
  readonly code: string;
  readonly retryable: boolean;
  readonly details?: Record<string, unknown>;

  constructor(status: number, body: APIErrorBody) {
    super(body.message);
    this.name = "TacetAPIError";
    this.status = status;
    this.code = body.code;
    this.retryable = body.retryable;
    this.details = body.details;
  }
}

export interface EventHandlers {
  onSnapshot?: (ev: SnapshotEvent) => void;
  onPlayback?: (ev: PlaybackEvent) => void;
  onVolume?: (ev: VolumeEvent) => void;
  onQueue?: (ev: QueueEvent) => void;
  onZoneError?: (ev: ZoneErrorEvent) => void;
  onZonesUpdated?: (ev: ZonesUpdatedEvent) => void;
  onGroupsUpdated?: (ev: GroupsUpdatedEvent) => void;
  onSettingsUpdated?: (ev: Settings) => void;
  onQobuzStatus?: (ev: QobuzStatus) => void;
  onRadioLibraryUpdated?: () => void;
  onHomeUpdated?: (ev: { sections: string[] }) => void;
  onHistoryUpdated?: () => void;
  onLibraryUpdated?: (ev: LibraryStatus) => void;
  onPlaylistsUpdated?: (ev: PlaylistsUpdatedEvent) => void;
  onEnrichmentStatus?: (ev: EnrichmentStatus) => void;
  onRecommendationsStatus?: (ev: RecommendStatus) => void;
  onResync?: () => void;
  onOpen?: () => void;
  onError?: () => void;
}

export interface RequestOptions {
  signal?: AbortSignal;
  timeoutMs?: number;
}

export interface ClientOptions {
  baseUrl?: string;
  fetchImpl?: typeof fetch;
  eventSourceImpl?: typeof EventSource;
  defaultTimeoutMs?: number;
}

export interface PageQuery {
  q?: string;
  sort?: "artist" | "title" | "year";
  limit?: number;
  offset?: number;
}

export class ZoneClient {
  private readonly client: TacetClient;
  readonly zoneId: string;

  constructor(client: TacetClient, zoneId: string) {
    this.client = client;
    this.zoneId = zoneId;
  }

  private zonePath(suffix = ""): string {
    return `/api/v2/zones/${encodeURIComponent(this.zoneId)}${suffix}`;
  }

  get(opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(this.zonePath(), {}, undefined, opts);
  }

  play(source: QueueSource, startIndex = 0, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/queue"),
      { method: "PUT", body: JSON.stringify({ source, startIndex }) },
      undefined,
      opts,
    );
  }

  startRadio(req: StartRadioRequest, opts?: RequestOptions): Promise<StartRadioResponse> {
    return this.client.request(
      this.zonePath("/radio"),
      { method: "POST", body: JSON.stringify(req) },
      undefined,
      opts,
    );
  }

  addItems(
    source: QueueSource,
    params: { position?: QueuePosition; autoplay?: boolean } = {},
    opts?: RequestOptions,
  ): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/queue/items"),
      {
        method: "POST",
        body: JSON.stringify({
          source,
          position: params.position ?? "end",
          autoplay: params.autoplay ?? true,
        }),
      },
      undefined,
      opts,
    );
  }

  jump(itemId: string, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/queue/jump"),
      { method: "POST", body: JSON.stringify({ itemId }) },
      undefined,
      opts,
    );
  }

  removeItem(itemId: string, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath(`/queue/items/${encodeURIComponent(itemId)}`),
      { method: "DELETE" },
      undefined,
      opts,
    );
  }

  moveItem(itemId: string, toIndex: number, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath(`/queue/items/${encodeURIComponent(itemId)}/move`),
      { method: "POST", body: JSON.stringify({ toIndex }) },
      undefined,
      opts,
    );
  }

  clearQueue(opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(this.zonePath("/queue"), { method: "DELETE" }, undefined, opts);
  }

  transport(action: TransportAction, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(this.zonePath(`/transport/${action}`), { method: "POST" }, undefined, opts);
  }

  seek(positionSec: number, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/transport/seek"),
      { method: "POST", body: JSON.stringify({ positionSec: Math.max(0, Math.round(positionSec)) }) },
      undefined,
      opts,
    );
  }

  /** Move playback from this zone to another device; the source stops once the target starts. */
  transfer(toZoneId: string, opts?: RequestOptions): Promise<TransferResult> {
    return this.client.request(
      this.zonePath("/transfer"),
      { method: "POST", body: JSON.stringify({ toZoneId }) },
      undefined,
      opts,
    );
  }

  setVolume(volume: number, opts?: RequestOptions): Promise<ZoneSnapshot> {
    const clamped = Math.max(0, Math.min(100, Math.round(volume)));
    return this.client.request(
      this.zonePath("/volume"),
      { method: "PUT", body: JSON.stringify({ volume: clamped }) },
      undefined,
      opts,
    );
  }

  setMute(muted: boolean, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/mute"),
      { method: "PUT", body: JSON.stringify({ muted }) },
      undefined,
      opts,
    );
  }

  setQuality(quality: AudioQuality, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/quality"),
      { method: "PUT", body: JSON.stringify({ quality }) },
      undefined,
      opts,
    );
  }

  setShuffle(enabled: boolean, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/shuffle"),
      { method: "PUT", body: JSON.stringify({ enabled }) },
      undefined,
      opts,
    );
  }

  setRepeat(mode: RepeatMode, opts?: RequestOptions): Promise<ZoneSnapshot> {
    return this.client.request(
      this.zonePath("/repeat"),
      { method: "PUT", body: JSON.stringify({ mode }) },
      undefined,
      opts,
    );
  }
}

export class TacetClient {
  private readonly baseUrl: string;
  private readonly fetchImpl: typeof fetch;
  private readonly eventSourceImpl?: typeof EventSource;
  private readonly defaultTimeoutMs?: number;
  /**
   * The local browser player's session token, attached to API calls as
   * `x-player-token`. The server validates it per target zone, so it lets a
   * (private-by-default) browser tab drive its OWN output from anywhere without
   * granting any peer control of other devices. Cleared when the player is off.
   */
  private playerToken = "";

  constructor(opts: ClientOptions = {}) {
    this.baseUrl = (opts.baseUrl ?? "").replace(/\/+$/, "");
    this.fetchImpl = opts.fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
    this.eventSourceImpl = opts.eventSourceImpl;
    this.defaultTimeoutMs = opts.defaultTimeoutMs;
  }

  /** Sets the browser player's ownership token used to authorize control of its own zone. */
  setPlayerToken(token: string): void {
    this.playerToken = token ?? "";
  }

  /**
   * Resolves a server-relative media/artwork path (e.g. "/media/art/local:...")
   * against baseUrl while leaving absolute http(s) URLs untouched.
   */
  resolveUrl(pathOrUrl?: string): string {
    if (!pathOrUrl) return "";
    if (/^https?:\/\//i.test(pathOrUrl)) return pathOrUrl;
    if (!this.baseUrl) return pathOrUrl;
    return `${this.baseUrl}${pathOrUrl.startsWith("/") ? "" : "/"}${pathOrUrl}`;
  }

  /** Returns a scoped facade for controlling a specific zone. */
  zone(zoneId: string): ZoneClient {
    return new ZoneClient(this, zoneId);
  }

  private url(path: string, query?: Record<string, string | string[] | number | undefined>): string {
    const base = `${this.baseUrl}${path}`;
    if (!query) return base;
    const params = new URLSearchParams();
    for (const [key, val] of Object.entries(query)) {
      if (val === undefined || val === "") continue;
      if (Array.isArray(val)) {
        for (const item of val) {
          if (item !== "") params.append(key, item);
        }
      } else {
        params.set(key, String(val));
      }
    }
    const qs = params.toString();
    return qs ? `${base}?${qs}` : base;
  }

  async request<T>(
    path: string,
    init: RequestInit = {},
    query?: Record<string, string | string[] | number | undefined>,
    opts?: RequestOptions,
  ): Promise<T> {
    const headers = new Headers(init.headers);
    if (init.body !== undefined && !headers.has("Content-Type")) {
      headers.set("Content-Type", "application/json");
    }
    // Present the browser player's token so the server can authorize control of the
    // tab's own (private) zone. Skipped when a caller already set an explicit token.
    if (
      this.playerToken &&
      path.startsWith("/api/v2/") &&
      !headers.has("Authorization") &&
      !headers.has("x-player-token")
    ) {
      headers.set("x-player-token", this.playerToken);
    }

    const timeoutMs = opts?.timeoutMs ?? this.defaultTimeoutMs;
    let timeoutCtrl: AbortController | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let signal = opts?.signal;

    if (timeoutMs && timeoutMs > 0) {
      timeoutCtrl = new AbortController();
      timer = setTimeout(() => timeoutCtrl?.abort(new Error(`Request timed out after ${timeoutMs}ms`)), timeoutMs);
      signal = signal ? AbortSignal.any([signal, timeoutCtrl.signal]) : timeoutCtrl.signal;
    }

    try {
      const res = await this.fetchImpl(this.url(path, query), { cache: "no-cache", ...init, headers, signal });
      const text = await res.text();
      let payload: unknown = undefined;
      let parseErr: unknown = undefined;
      if (text) {
        try {
          payload = JSON.parse(text);
        } catch (err) {
          parseErr = err;
        }
      }
      if (!res.ok) {
        throw parseAPIError(res.status, payload, text);
      }
      if (res.status === 204) {
        return undefined as T;
      }
      if (!text) {
        throw new TacetAPIError(res.status, {
          code: "INVALID_RESPONSE",
          message: `Empty response from ${path}`,
          retryable: true,
        });
      }
      if (parseErr !== undefined) {
        throw new TacetAPIError(res.status, {
          code: "INVALID_RESPONSE",
          message: `Invalid JSON response from ${path}`,
          retryable: true,
        });
      }
      return payload as T;
    } finally {
      if (timer !== undefined) clearTimeout(timer);
    }
  }

  // System & Settings
  info(opts?: RequestOptions): Promise<ServerInfo> {
    return this.request("/api/v2/info", {}, undefined, opts);
  }

  getSettings(opts?: RequestOptions): Promise<Settings> {
    return this.request("/api/v2/settings", {}, undefined, opts);
  }

  patchSettings(
    patch: {
      streamMode?: StreamMode;
      qobuzMaxQuality?: QobuzQuality;
      libraryWatchEnabled?: boolean;
      libraryScanIntervalMin?: number;
    },
    opts?: RequestOptions,
  ): Promise<Settings> {
    return this.request("/api/v2/settings", { method: "PATCH", body: JSON.stringify(patch) }, undefined, opts);
  }

  updateDevice(
    id: string,
    patch: UpdateDeviceRequest,
    opts?: RequestOptions,
  ): Promise<DeviceSettings> {
    return this.request(
      `/api/v2/devices/${encodeURIComponent(id)}`,
      { method: "PATCH", body: JSON.stringify(patch) },
      undefined,
      opts,
    );
  }

  /** List devices flagged hidden so they can be un-hidden from the UI (any viewer). */
  listHiddenDevices(opts?: RequestOptions): Promise<HiddenDevice[]> {
    return this.request("/api/v2/devices/hidden", { method: "GET" }, undefined, opts);
  }

  // Zones & discovery
  listZones(opts?: RequestOptions): Promise<ZonesResponse> {
    return this.request("/api/v2/zones", {}, undefined, opts);
  }

  discoverZones(opts?: RequestOptions): Promise<DiscoverZonesResponse> {
    return this.request("/api/v2/zones/discover", { method: "POST" }, undefined, opts);
  }

  connectZone(url: string, opts?: RequestOptions): Promise<ConnectZoneResponse> {
    return this.request("/api/v2/zones/connect", { method: "POST", body: JSON.stringify({ url }) }, undefined, opts);
  }

  listSavedRenderers(opts?: RequestOptions): Promise<SavedRenderersResponse> {
    return this.request("/api/v2/zones/connect", {}, undefined, opts);
  }

  /** Forget a manually added renderer by URL, whether or not it is currently reachable. */
  forgetSavedRenderer(url: string, opts?: RequestOptions): Promise<{ forgot: string; savedRenderers: SavedRenderer[]; zones: ZoneSnapshot[] }> {
    return this.request("/api/v2/zones/connect", { method: "DELETE", body: JSON.stringify({ url }) }, undefined, opts);
  }

  removeZone(zoneId: string, opts?: RequestOptions): Promise<{ removed: boolean; zoneId: string }> {
    return this.request(`/api/v2/zones/${encodeURIComponent(zoneId)}`, { method: "DELETE" }, undefined, opts);
  }

  // Multi-room groups (Songcast)
  listGroups(opts?: RequestOptions): Promise<GroupsResponse> {
    return this.request("/api/v2/groups", {}, undefined, opts);
  }

  createGroup(body: CreateGroupRequest, opts?: RequestOptions): Promise<GroupResponse> {
    return this.request("/api/v2/groups", { method: "POST", body: JSON.stringify(body) }, undefined, opts);
  }

  deleteGroup(groupId: string, opts?: RequestOptions): Promise<GroupResponse> {
    return this.request(`/api/v2/groups/${encodeURIComponent(groupId)}`, { method: "DELETE" }, undefined, opts);
  }

  patchGroup(groupId: string, body: PatchGroupRequest, opts?: RequestOptions): Promise<GroupResponse> {
    return this.request(`/api/v2/groups/${encodeURIComponent(groupId)}`, { method: "PATCH", body: JSON.stringify(body) }, undefined, opts);
  }

  relinkGroup(groupId: string, opts?: RequestOptions): Promise<GroupsResponse> {
    return this.request(`/api/v2/groups/${encodeURIComponent(groupId)}/relink`, { method: "POST" }, undefined, opts);
  }

  // Live SSE stream
  subscribeEvents(handlers: EventHandlers, zoneIds?: string[]): () => void {
    const ES = this.eventSourceImpl ?? globalThis.EventSource;
    const url = this.url("/api/v2/events", zoneIds?.length ? { zone: zoneIds } : undefined);
    let active: EventSource | null = null;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let delayMs = 1000;

    const connect = () => {
      retry = undefined;
      const es = new ES(url);
      active = es;
      es.onopen = () => {
        if (active !== es) return;
        delayMs = 1000;
        handlers.onOpen?.();
      };
      es.onerror = () => {
        if (active !== es) return;
        // CONNECTING already has a native retry, including Last-Event-ID.
        if (typeof es.readyState === "number" && es.readyState === ES.CLOSED) {
          active = null;
          es.close();
          retry = setTimeout(connect, delayMs);
          delayMs = Math.min(delayMs * 2, 10_000);
        }
        handlers.onError?.();
      };

      const bind = <T>(eventName: string, cb?: (data: T) => void) => {
        if (!cb) return;
        es.addEventListener(eventName, (ev) => {
          if (active !== es) return;
          try {
            cb(JSON.parse((ev as MessageEvent<string>).data) as T);
          } catch {
            // Malformed SSE frame; request resync
            handlers.onResync?.();
          }
        });
      };

      bind<SnapshotEvent>("snapshot", handlers.onSnapshot);
      bind<PlaybackEvent>("zone.playback", handlers.onPlayback);
      bind<VolumeEvent>("zone.volume", handlers.onVolume);
      bind<QueueEvent>("zone.queue", handlers.onQueue);
      bind<ZoneErrorEvent>("zone.error", handlers.onZoneError);
      bind<ZonesUpdatedEvent>("zones.updated", handlers.onZonesUpdated);
      bind<GroupsUpdatedEvent>("groups.updated", handlers.onGroupsUpdated);
      bind<Settings>("settings.updated", handlers.onSettingsUpdated);
      bind<QobuzStatus>("qobuz.status", handlers.onQobuzStatus);
      bind<null>("radio.library.updated", handlers.onRadioLibraryUpdated);
      bind<{ sections: string[] }>("home.updated", handlers.onHomeUpdated);
      bind<Record<string, never>>("history.updated", handlers.onHistoryUpdated);
      bind<LibraryStatus>("library.updated", handlers.onLibraryUpdated);
      bind<PlaylistsUpdatedEvent>("playlists.updated", handlers.onPlaylistsUpdated);
      bind<EnrichmentStatus>("enrichment.status", handlers.onEnrichmentStatus);
      bind<RecommendStatus>("recommendations.status", handlers.onRecommendationsStatus);
      es.addEventListener("resync", () => {
        if (active === es) handlers.onResync?.();
      });
    };

    connect();
    return () => {
      clearTimeout(retry);
      const es = active;
      active = null;
      es?.close();
    };
  }

  // Remote HTTP/SSE audio player endpoints

  registerPlayer(
    body: RegisterPlayerRequest,
    token?: string,
    opts?: RequestOptions,
  ): Promise<PlayerRegistration> {
    const headers: Record<string, string> = {};
    if (token) headers.Authorization = `Bearer ${token}`;
    return this.request<PlayerRegistration>(
      "/api/v2/players",
      {
        method: "POST",
        headers,
        body: JSON.stringify(body),
      },
      undefined,
      opts,
    );
  }

  updatePlayer(
    zoneId: string,
    body: UpdatePlayerRequest,
    token?: string,
    opts?: RequestOptions,
  ): Promise<{ zoneId: string; renderer: PlayerRegistration["renderer"] }> {
    const headers: Record<string, string> = {};
    if (token) headers.Authorization = `Bearer ${token}`;
    return this.request<{ zoneId: string; renderer: PlayerRegistration["renderer"] }>(
      `/api/v2/players/${encodeURIComponent(zoneId)}`,
      {
        method: "PATCH",
        headers,
        body: JSON.stringify(body),
      },
      undefined,
      opts,
    );
  }

  reportPlayerState(
    zoneId: string,
    report: PlayerStateReport,
    token?: string,
    opts?: RequestOptions,
  ): Promise<void> {
    const headers: Record<string, string> = {};
    if (token) headers.Authorization = `Bearer ${token}`;
    return this.request<void>(
      `/api/v2/players/${encodeURIComponent(zoneId)}/state`,
      {
        method: "POST",
        headers,
        body: JSON.stringify(report),
      },
      undefined,
      opts,
    );
  }

  unregisterPlayer(
    zoneId: string,
    token?: string,
    opts?: RequestOptions,
  ): Promise<{ unregistered: boolean; zoneId: string }> {
    const headers: Record<string, string> = {};
    if (token) headers.Authorization = `Bearer ${token}`;
    return this.request<{ unregistered: boolean; zoneId: string }>(
      `/api/v2/players/${encodeURIComponent(zoneId)}`,
      { method: "DELETE", headers },
      undefined,
      opts,
    );
  }

  subscribePlayerCommands(
    zoneId: string,
    handlers: {
      onConnected?: (info: { zoneId: string; streamId: number }) => void;
      onCommand?: (cmd: PlayerCommand) => void;
      onReplaced?: (reason: string) => void;
      /** Another tab already owns the engine and is actively playing; this tab
       *  should stay a pure controller instead of stealing the stream. */
      onViewer?: (info: { zoneId: string }) => void;
      onError?: () => void;
    },
    token?: string,
  ): () => void {
    const Ctor = this.eventSourceImpl ?? globalThis.EventSource;
    const url = this.url(`/api/v2/players/${encodeURIComponent(zoneId)}/commands`);
    // A separately hosted client cannot rely on the player's SameSite cookie.
    const es = this.baseUrl && token
      ? new FetchEventSource(url, {
          fetch: (input, init) => this.fetchImpl(input, {
            ...init, headers: { ...init.headers, Authorization: `Bearer ${token}` },
            credentials: "omit", redirect: "error",
          }),
        })
      : new Ctor(url, { withCredentials: true });
    const parse = <T,>(ev: Event): T | null => {
      try {
        return JSON.parse((ev as MessageEvent<string>).data) as T;
      } catch {
        return null;
      }
    };
    es.addEventListener("connected", (ev: Event) => {
      const data = parse<{ zoneId: string; streamId: number }>(ev);
      if (data) handlers.onConnected?.(data);
    });
    es.addEventListener("command", (ev: Event) => {
      const cmd = parse<PlayerCommand>(ev);
      if (cmd) handlers.onCommand?.(cmd);
    });
    es.addEventListener("replaced", (ev: Event) => {
      const data = parse<{ reason?: string }>(ev);
      handlers.onReplaced?.(data?.reason ?? "replaced");
      es.close();
    });
    es.addEventListener("viewer", (ev: Event) => {
      es.close();
      const data = parse<{ zoneId: string }>(ev);
      handlers.onViewer?.(data ?? { zoneId });
    });
    es.onerror = () => handlers.onError?.();
    return () => es.close();
  }

  // Unified multi-source library (local NAS + remote providers)
  libraryStatus(opts?: RequestOptions): Promise<LibraryStatus> {
    return this.request("/api/v2/library/status", {}, undefined, opts);
  }

  listLibraryAlbums(query: LibraryAlbumsQuery = {}, opts?: RequestOptions): Promise<PagedResponse<Album>> {
    const params: Record<string, string | number | undefined> = {
      q: query.q,
      source: query.source && query.source !== "all" ? query.source : undefined,
      provider: query.provider,
      artist: query.artist,
      genre: query.genre,
      sort: query.sort,
      groupVersions: query.groupVersions ? "true" : undefined,
      limit: query.limit,
      offset: query.offset,
    };
    return this.request("/api/v2/library/albums", {}, params, opts);
  }

  listLocalAlbums(query: PageQuery = {}, opts?: RequestOptions): Promise<PagedResponse<Album>> {
    return this.request("/api/v2/library/albums", {}, { ...query }, opts);
  }

  getLibraryAlbum(id: string, opts?: RequestOptions): Promise<Album> {
    return this.request(`/api/v2/library/albums/${encodeURIComponent(id)}`, {}, undefined, opts);
  }

  getLocalAlbum(id: string, opts?: RequestOptions): Promise<Album> {
    return this.getLibraryAlbum(id, opts);
  }

  listLibraryTracks(query: LibraryTracksQuery = {}, opts?: RequestOptions): Promise<PagedResponse<Track>> {
    const params: Record<string, string | number | undefined> = {
      q: query.q,
      source: query.source && query.source !== "all" ? query.source : undefined,
      provider: query.provider,
      artist: query.artist,
      albumId: query.albumId,
      album: query.album,
      genre: query.genre,
      sort: query.sort,
      dir: query.dir,
      limit: query.limit,
      offset: query.offset,
    };
    return this.request("/api/v2/library/tracks", {}, params, opts);
  }

  listLocalTracks(query: Pick<PageQuery, "q" | "limit" | "offset"> = {}, opts?: RequestOptions): Promise<PagedResponse<Track>> {
    return this.request("/api/v2/library/tracks", {}, { ...query }, opts);
  }

  listLibraryArtists(query: LibraryArtistsQuery = {}, opts?: RequestOptions): Promise<PagedResponse<ArtistSummary>> {
    const params: Record<string, string | number | undefined> = {
      q: query.q,
      source: query.source && query.source !== "all" ? query.source : undefined,
      provider: query.provider,
      genre: query.genre,
      limit: query.limit,
      offset: query.offset,
    };
    return this.request("/api/v2/library/artists", {}, params, opts);
  }

  async listLibraryGenres(
    query: Pick<LibraryArtistsQuery, "source" | "provider"> = {},
    opts?: RequestOptions,
  ): Promise<{ items: GenreSummary[] }> {
    const params: Record<string, string | number | undefined> = {
      source: query.source && query.source !== "all" ? query.source : undefined,
      provider: query.provider,
    };
    // The filter needs the complete facet list, not just the first page.
    const items: GenreSummary[] = [];
    for (let count = 0; ; count++) {
      const page = await this.request<PagedResponse<GenreSummary>>("/api/v2/library/genres", {}, params, opts);
      if (!page.items.length) return { items };
      if (page.offset !== items.length || !Number.isInteger(page.limit) || page.limit < page.items.length ||
          page.limit > 500 || !Number.isInteger(page.total) || page.total > 100_000 || count >= 500) {
        throw new Error("Invalid genre page");
      }
      items.push(...page.items);
      if (items.length >= page.total) return { items };
      params.offset = items.length;
    }
  }

  getHeavyRotation(
    days = 30,
    limit = 20,
    opts?: RequestOptions,
  ): Promise<{ days: number; items: HeavyRotationAlbum[] }> {
    return this.request("/api/v2/library/heavy-rotation", {}, { days, limit }, opts);
  }

  getRecentlyPlayed(opts?: RequestOptions): Promise<{ items: Album[] }> {
    return this.request("/api/v2/library/recently-played", {}, {}, opts);
  }

  getHistory(
    limit = 50,
    opts?: RequestOptions,
  ): Promise<{ items: PlayHistoryEntry[]; total: number; limit: number; offset: number }> {
    return this.request("/api/v2/library/history", {}, { limit }, opts);
  }

  getDailyPicks(limit = 6, opts?: RequestOptions): Promise<DailyPicksResponse> {
    return this.request("/api/v2/daily-picks", {}, { limit }, opts);
  }

  getMixes(opts?: RequestOptions): Promise<MixesResponse> {
    return this.request("/api/v2/mixes", {}, {}, opts);
  }

  getRecentReleases(limit = 10, opts?: RequestOptions): Promise<RecentReleasesResponse> {
    return this.request("/api/v2/releases/for-you", {}, { limit }, opts);
  }

  getPopularReleases(limit = 6, opts?: RequestOptions): Promise<RecentReleasesResponse> {
    return this.request("/api/v2/releases/popular", {}, { limit }, opts);
  }

  getMix(mixId: string, opts?: RequestOptions): Promise<MixDetail> {
    return this.request(`/api/v2/mixes/${encodeURIComponent(mixId)}`, {}, {}, opts);
  }

  getUnifiedSearch(
    query: string,
    tier: "library" | "all" = "all",
    limit = 8,
    opts?: RequestOptions,
  ): Promise<{ library: LibrarySearchResult; remote: QobuzSearchResult | null; remoteError?: string }> {
    return this.request("/api/v2/search", {}, { q: query, tier, limit }, opts);
  }

  searchLibrary(
    query: string,
    limit = 8,
    opts?: RequestOptions,
  ): Promise<LibrarySearchResult> {
    return this.request("/api/v2/library/search", {}, { q: query, limit }, opts);
  }

  rescanLibrary(wait = false, opts?: RequestOptions): Promise<LibraryStatus> {
    return this.request("/api/v2/library/rescan", { method: "POST" }, wait ? { wait: "true" } : undefined, opts);
  }

  syncLibrary(provider = "all", wait = false, opts?: RequestOptions): Promise<LibraryStatus> {
    return this.request(
      "/api/v2/library/sync",
      { method: "POST" },
      { provider, ...(wait ? { wait: "true" } : {}) },
      opts,
    );
  }

  addRemoteAlbum(provider: string, externalId: string, opts?: RequestOptions): Promise<Album> {
    return this.request(
      "/api/v2/library/remote/albums",
      { method: "POST", body: JSON.stringify({ provider, externalId }) },
      undefined,
      opts,
    );
  }

  removeRemoteAlbum(id: string, opts?: RequestOptions): Promise<{ removed: boolean; id: string }> {
    return this.request(`/api/v2/library/remote/albums/${encodeURIComponent(id)}`, { method: "DELETE" }, undefined, opts);
  }

  addRemoteTrack(provider: string, externalId: string, opts?: RequestOptions): Promise<Track> {
    return this.request(
      "/api/v2/library/remote/tracks",
      { method: "POST", body: JSON.stringify({ provider, externalId }) },
      undefined,
      opts,
    );
  }

  removeRemoteTrack(id: string, opts?: RequestOptions): Promise<{ removed: boolean; id: string }> {
    return this.request(`/api/v2/library/remote/tracks/${encodeURIComponent(id)}`, { method: "DELETE" }, undefined, opts);
  }

  setPrimaryVersion(albumId: string, opts?: RequestOptions): Promise<Album> {
    return this.request(`/api/v2/library/albums/${encodeURIComponent(albumId)}/primary`, { method: "POST" }, undefined, opts);
  }

  groupVersions(albumIds: string[], opts?: RequestOptions): Promise<{ versionGroupId: string }> {
    return this.request(
      "/api/v2/library/versions/group",
      { method: "POST", body: JSON.stringify({ albumIds }) },
      undefined,
      opts,
    );
  }

  ungroupVersion(albumId: string, opts?: RequestOptions): Promise<Album> {
    return this.request(
      `/api/v2/library/albums/${encodeURIComponent(albumId)}/version-group`,
      { method: "DELETE" },
      undefined,
      opts,
    );
  }

  // Qobuz
  qobuzOAuthStartURL(): string {
    return this.url("/api/v2/qobuz/oauth/start");
  }

  qobuzStatus(opts?: RequestOptions): Promise<QobuzStatus> {
    return this.request("/api/v2/qobuz/status", {}, undefined, opts);
  }

  qobuzLogin(req: QobuzLoginRequest, opts?: RequestOptions): Promise<QobuzStatus> {
    return this.request("/api/v2/qobuz/login", { method: "POST", body: JSON.stringify(req) }, undefined, opts);
  }

  qobuzLogout(opts?: RequestOptions): Promise<QobuzStatus> {
    return this.request("/api/v2/qobuz/session", { method: "DELETE" }, undefined, opts);
  }

  qobuzSearch(
    query: string,
    paging: { limit?: number; offset?: number } = {},
    opts?: RequestOptions,
  ): Promise<QobuzSearchResult> {
    return this.request("/api/v2/qobuz/search", {}, { q: query, ...paging }, opts);
  }

  qobuzArtist(
    params: { id?: number; name?: string; limit?: number; additionalOnly?: boolean },
    opts?: RequestOptions,
  ): Promise<QobuzArtistDetail> {
    return this.request(
      "/api/v2/qobuz/artist",
      {},
      { id: params.id, name: params.name, limit: params.limit, additionalOnly: params.additionalOnly ? "true" : undefined },
      opts,
    );
  }

  qobuzAlbum(id: string, opts?: RequestOptions): Promise<Album> {
    return this.request(`/api/v2/qobuz/albums/${encodeURIComponent(id)}`, {}, undefined, opts);
  }

  getDiscover(genreIds?: number[], opts?: RequestOptions): Promise<DiscoverFeed> {
    const genreParam = genreIds && genreIds.length > 0 ? genreIds.join(",") : undefined;
    return this.request("/api/v2/discover", {}, { genreIds: genreParam }, opts);
  }

  getDiscoverShelf(
    slug: string,
    params: { genreIds?: number[]; limit?: number; offset?: number } = {},
    opts?: RequestOptions,
  ): Promise<DiscoverShelfPage> {
    const genreParam = params.genreIds && params.genreIds.length > 0 ? params.genreIds.join(",") : undefined;
    return this.request(
      `/api/v2/discover/shelves/${encodeURIComponent(slug)}`,
      {},
      { genreIds: genreParam, limit: params.limit, offset: params.offset },
      opts,
    );
  }

  getSimilarAlbums(
    albumId: string,
    limit = 12,
    opts?: RequestOptions,
    mode?: SimilarMode,
  ): Promise<UnifiedAlbumsResponse> {
    return this.request(
      `/api/v2/albums/${encodeURIComponent(albumId)}/similar`,
      {},
      { limit, mode: mode && mode !== "personalized" ? mode : undefined },
      opts,
    );
  }

  getSimilarArtists(artistId: number, limit = 12, opts?: RequestOptions): Promise<{ items: QobuzArtist[] }> {
    return this.request(`/api/v2/artists/${encodeURIComponent(String(artistId))}/similar`, {}, { limit }, opts);
  }

  getUnifiedSimilarArtists(
    name: string,
    qobuzId?: number,
    limit = 12,
    opts?: RequestOptions,
    mode?: SimilarMode,
  ): Promise<UnifiedArtistsResponse> {
    return this.request(
      "/api/v2/artists/similar",
      {},
      {
        name,
        qobuzId: qobuzId && qobuzId > 0 ? qobuzId : undefined,
        limit,
        mode: mode && mode !== "personalized" ? mode : undefined,
      },
      opts,
    );
  }

  getTrackSuggestions(
    trackId: string,
    limit = 20,
    opts?: RequestOptions,
    mode?: SimilarMode,
  ): Promise<TrackSuggestions> {
    return this.request(
      `/api/v2/tracks/${encodeURIComponent(trackId)}/suggestions`,
      {},
      { limit, mode },
      opts,
    );
  }

  getUnifiedSimilarTracks(
    trackId: string,
    limit = 20,
    opts?: RequestOptions,
    mode?: SimilarMode,
  ): Promise<UnifiedTracksResponse> {
    return this.request(
      `/api/v2/tracks/${encodeURIComponent(trackId)}/similar`,
      {},
      { limit, mode: mode && mode !== "personalized" ? mode : undefined },
      opts,
    );
  }

  getRecommendationsStatus(opts?: RequestOptions): Promise<RecommendStatus> {
    return this.request("/api/v2/recommendations/status", {}, undefined, opts);
  }

  setRecommendationsConfig(
    enabled: boolean,
    variant?: RecommendBundleVariant,
    opts?: RequestOptions,
  ): Promise<RecommendStatus> {
    return this.request(
      "/api/v2/recommendations/config",
      {
        method: "PUT",
        body: JSON.stringify(variant ? { enabled, variant } : { enabled }),
      },
      undefined,
      opts,
    );
  }

  getRadioStreamFacts(trace: string, opts?: RequestOptions): Promise<RadioStreamFacts> {
    return this.request(`/api/v2/radio/streams/${encodeURIComponent(trace)}`, {}, undefined, opts);
  }

  getRadioHome(opts?: RequestOptions): Promise<RadioHomeResponse> {
    return this.request("/api/v2/radio/home", {}, undefined, opts);
  }

  getRadioStations(params: RadioStationsQuery = {}, opts?: RequestOptions): Promise<RadioStationsResponse> {
    const { q, collection, genre, country, language, sort, offset, limit, includeDirectory } = params;
    return this.request("/api/v2/radio/stations", { cache: "no-store" }, {
      q, collection, genre, country, language, sort, offset, limit, includeDirectory: includeDirectory?.toString(),
    }, opts);
  }

  getRadioNearby(params: RadioNearbyQuery, opts?: RequestOptions): Promise<RadioNearbyResponse> {
    const { lat, lon, country, region, offset, limit, includeDirectory } = params;
    return this.request("/api/v2/radio/nearby", { cache: "no-store" }, {
      lat, lon, country, region, offset, limit, includeDirectory: includeDirectory?.toString(),
    }, opts);
  }

  getRadioStation(id: string, opts?: RequestOptions): Promise<RadioStation> {
    return this.request(`/api/v2/radio/stations/${encodeURIComponent(id)}`, {}, undefined, opts);
  }

  getRadioLibrary(opts?: RequestOptions): Promise<RadioLibrary> {
    return this.request("/api/v2/radio/library", {}, undefined, opts);
  }

  setRadioFavorite(stationId: string, favorite: boolean, opts?: RequestOptions): Promise<RadioLibrary> {
    return this.request(
      `/api/v2/radio/favorites/${encodeURIComponent(stationId)}`,
      { method: favorite ? "PUT" : "DELETE" },
      undefined,
      opts,
    );
  }

  previewRadio(req: StartRadioRequest, opts?: RequestOptions): Promise<RadioPreviewResponse> {
    return this.request("/api/v2/radio/preview", { method: "POST", body: JSON.stringify(req) }, undefined, opts);
  }

  getEnrichmentStatus(opts?: RequestOptions): Promise<EnrichmentStatus> {
    return this.request("/api/v2/library/enrichment", {}, undefined, opts);
  }

  runEnrichment(retryFailed = false, opts?: RequestOptions): Promise<EnrichmentStatus> {
    const query = retryFailed ? { retryFailed: "true" } : undefined;
    return this.request("/api/v2/library/enrichment/run", { method: "POST" }, query, opts);
  }

  // Playlists

  listPlaylists(opts?: RequestOptions): Promise<PlaylistsResponse> {
    return this.request("/api/v2/playlists", {}, undefined, opts);
  }

  syncPlaylists(opts?: RequestOptions): Promise<SyncPlaylistsResponse> {
    return this.request("/api/v2/playlists/sync", { method: "POST" }, undefined, opts);
  }

  copyPlaylist(
    playlistId: string,
    req?: { name?: string; syncToQobuz?: boolean },
    opts?: RequestOptions,
  ): Promise<PlaylistDetail> {
    return this.request(
      `/api/v2/playlists/${encodeURIComponent(playlistId)}/copy`,
      { method: "POST", body: JSON.stringify(req ?? {}) },
      undefined,
      opts,
    );
  }

  getPlaylist(playlistId: string, opts?: RequestOptions): Promise<PlaylistDetail> {
    return this.request(`/api/v2/playlists/${encodeURIComponent(playlistId)}`, {}, undefined, opts);
  }

  /** Read-only detail of a public Qobuz playlist (any owner). */
  qobuzPlaylist(playlistId: number, opts?: RequestOptions): Promise<RemotePlaylistDetail> {
    return this.request(`/api/v2/qobuz/playlists/${playlistId}`, {}, undefined, opts);
  }

  /** Save a public Qobuz playlist into the library as an editable local playlist. */
  importQobuzPlaylist(playlistId: number, snapshotRevision: string, opts?: RequestOptions): Promise<PlaylistDetail> {
    return this.request(
      "/api/v2/playlists/import-qobuz",
      { method: "POST", body: JSON.stringify({ playlistId, snapshotRevision }) },
      undefined,
      opts,
    );
  }

  createPlaylist(
    req: {
      name: string;
      description?: string;
      trackIds?: string[];
      tracks?: PlaylistTrackInput[];
      syncToQobuz?: boolean;
    },
    opts?: RequestOptions,
  ): Promise<PlaylistDetail> {
    return this.request("/api/v2/playlists", { method: "POST", body: JSON.stringify(req) }, undefined, opts);
  }

  updatePlaylist(
    playlistId: string,
    req: { name?: string; description?: string; syncToQobuz?: boolean },
    opts?: RequestOptions,
  ): Promise<PlaylistDetail> {
    return this.request(
      `/api/v2/playlists/${encodeURIComponent(playlistId)}`,
      { method: "PATCH", body: JSON.stringify(req) },
      undefined,
      opts,
    );
  }

  deletePlaylist(playlistId: string, opts?: RequestOptions): Promise<{ removed: boolean; id: string }> {
    return this.request(
      `/api/v2/playlists/${encodeURIComponent(playlistId)}`,
      { method: "DELETE" },
      undefined,
      opts,
    );
  }

  addPlaylistTracks(
    playlistId: string,
    req: { trackIds?: string[]; tracks?: PlaylistTrackInput[]; allowDuplicates?: boolean },
    opts?: RequestOptions,
  ): Promise<PlaylistAddTracksResponse> {
    return this.request(
      `/api/v2/playlists/${encodeURIComponent(playlistId)}/tracks`,
      { method: "POST", body: JSON.stringify(req) },
      undefined,
      opts,
    );
  }

  removePlaylistTrack(playlistId: string, itemId: string, opts?: RequestOptions): Promise<PlaylistDetail> {
    return this.request(
      `/api/v2/playlists/${encodeURIComponent(playlistId)}/tracks/${encodeURIComponent(itemId)}`,
      { method: "DELETE" },
      undefined,
      opts,
    );
  }

  movePlaylistTrack(
    playlistId: string,
    itemId: string,
    toPosition: number,
    opts?: RequestOptions,
  ): Promise<PlaylistDetail> {
    return this.request(
      `/api/v2/playlists/${encodeURIComponent(playlistId)}/tracks/${encodeURIComponent(itemId)}/move`,
      { method: "POST", body: JSON.stringify({ toPosition }) },
      undefined,
      opts,
    );
  }

  getPlaylistSuggestions(
    playlistId: string,
    params?: { limit?: number; scope?: "all" | "local" | "qobuz"; exclude?: string },
    opts?: RequestOptions,
  ): Promise<PlaylistSuggestionsResponse> {
    return this.request(
      `/api/v2/playlists/${encodeURIComponent(playlistId)}/suggestions`,
      undefined,
      params,
      opts,
    );
  }
}

function parseAPIError(status: number, payload: unknown, rawText: string): TacetAPIError {
  if (typeof payload === "object" && payload !== null && "error" in payload) {
    const errVal = (payload as { error: unknown }).error;
    if (typeof errVal === "object" && errVal !== null && "message" in errVal) {
      const e = errVal as Partial<APIErrorBody>;
      return new TacetAPIError(status, {
        code: typeof e.code === "string" ? e.code : `HTTP_${status}`,
        message: typeof e.message === "string" ? e.message : `HTTP ${status}`,
        retryable: Boolean(e.retryable),
        details: e.details,
      });
    }
    if (typeof errVal === "string") {
      return new TacetAPIError(status, { code: `HTTP_${status}`, message: errVal, retryable: status >= 500 });
    }
  }
  return new TacetAPIError(status, {
    code: `HTTP_${status}`,
    message: rawText.trim() || `HTTP ${status}`,
    retryable: status >= 500,
  });
}

// Selected once at startup, before the playback hooks or queries mount.
export let tacetClient = new TacetClient();

export function selectTacetClient(client: TacetClient) {
  tacetClient = client;
}
