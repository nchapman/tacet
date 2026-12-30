# Scheduled jobs and fast Home recommendations

**Status: daily schedule implemented; production measurement pending.** Pre-change baseline: `tacet` `24d0313`, `tacet-mobile` `5a8fce6` (API v2, contract revision 2). Costs below are code-path budgets, not measurements. The [Qobuz cache](qobuz-caching-v2.md) tests established reuse of individual provider reads, not the latency or quality of personalized Home shelves.

**Decision: one daily edition of Home.** Generate Daily Picks, Today's Mixes, New Releases for You and Popular Picks for You at server-local midnight, even if no client is open. Save each completed shelf in memory and SQLite. Someone who spots an album at breakfast should be able to find it again that evening. Opening Home reads the results; it doesn't start a new round of recommendations.

Extend the existing warm-up runner into a small, reusable scheduler. Home needs a calendar trigger, startup recovery and retries, not a polling interval. Each shelf publishes independently: a failed chart request shouldn't delay today's mixes. Recently Played, Recently Added, Heavy Rotation and library membership stay live. Discover keeps its own provider freshness policy.

## Implementation and remaining rollout work

The [runner](../src/warmup.rs) owns four [Home jobs](../src/home_warmup.rs). They use local midnight, startup, dependency notifications and individual retries. The existing profile refresh path shares its build with readers instead of registering a fifth job. Picks and Mixes share overlapping grouped scans and batch unresolved track lookups. The two release shelves use fresh provider pages and preserve the existing ranking depth. Adaptive anchor shortcuts remain off pending quality comparisons.

When an enrichment pass commits matched or partially matched albums, the worker wakes blocked New Releases and Popular jobs once per pass. They recheck the taste profile without waiting for a Home visit. This does not invalidate a completed edition or bypass retry backoff.

Clients use `homeScope`, `homeDate` and `homeExpiresAt` from the manifest and daily sections, plus global `home.updated` hints. Read `GET /api/v2/diagnostics/jobs` on the server host for current registration, readiness, outcome, counts and retry timing. Use cache diagnostics for provider totals. The detailed per-stage metrics and persistence health below are targets, not current job fields. Page check times indicate successful freshness checks, not necessarily new upstream requests.

The [offline integration tests](../src/api/home_tests.rs) exercise startup publication with a synthetic engine and loopback provider, warm reads, rejected credentials, provisional results and diagnostics access. No live latency, representative-day traffic or recommendation-quality claim is implied. The remaining sections describe the baseline, design and acceptance targets.

## Why Home waited before this change

The [Home manifest](../src/api/handlers_home.rs) is local and cheap. Clients fetch independent sections in parallel. Keep that separation: a slow provider shouldn't hold up Recently Played. The expensive part is building the sections, even when the underlying Qobuz JSON is cached.

| Section | Current behavior | Proposed behavior |
|---|---|---|
| Recently Played, Recently Added, Heavy Rotation | Local library/history queries | Keep live; don't schedule |
| [Daily Picks](../src/dailypicks/mod.rs) | Startup and midnight warm-up; RAM and SQLite per date, account and limit; cold callers wait | One selection per local date; smaller limits read prefixes |
| [Today's Mixes](../src/mixes/mod.rs) | Daily summaries persisted; separate on-demand tracklists | Maintain summaries only; preserve IDs and lazy tracklists |
| [New Releases and Popular](../src/releases/mod.rs) | On demand, three-hour RAM cache per feed, catalog generation, model, auth generation and limit; 12-second build timeout | One durable ranking per feed per local date; serve all limits from it |
| [Discover](../src/qobuz/discover.rs) | Optional on Home; provider index cached for 15 minutes, genres for a day; local reranking | Measure separately. Defer scheduled warming of the default feed; never enumerate genre combinations |

Three distinct costs matter:

- **Network.** Each release feed requests three pages of 100 in parallel, even when the first page reports no more. That's up to six cold page reads and 600 candidates for two Home rows of at most 24 each. Daily Picks can visit three taste directions with two anchors each, sequentially. Each anchor can spend up to two seconds [matching a local album](../src/recommend/resolver.rs) and three seconds on similarity: up to 30 seconds of sequential timeout budgets, not a measured duration or a bound on total work. Matching itself can involve several provider requests.
- **Local work.** Picks and the [mix artist pool](../src/mixes/daily.rs) each scan up to 10,000 grouped albums. Both can query up to 100 tracks per unresolved album to derive an embedding. The mix builder searches a growing artist vector linearly. A separate [whole-library profile](../src/recommend/profile.rs) can scan up to 100,000 albums. The [request and background profile paths](../src/recommend/mod.rs) can rebuild it concurrently.
- **Publication.** [Only Picks and Mixes](../src/home_warmup.rs) are warmed today. A midnight job calling the existing release service could hit a three-hour row built just before midnight. A builder using ordinary stale-while-revalidate reads can also publish stale inputs with a new timestamp. A failed page currently just reduces the pool, indistinguishable from a complete feed to the ranker.

## Two responsibilities, one path to build a shelf

```text
startup / timer / dependency change / cache miss
                      |
              named job runner -------- diagnostics
                      |
        one builder per shelf, scope and date
             /                        \
   shared local inputs          shared Qobuz reads
             \                        /
              complete, validated result
                      |
           publish snapshot -> notify clients
                      |
Home section GET -> read snapshot -> apply live library and art state
```

The **runner** owns scheduling, admission, cancellation and outcomes. Each **shelf service** owns eligibility, input versions, data quality and publication. The runner doesn't know what an album is. The Qobuz client still owns credentials, provider keys, request sharing, retries, rate limits and upstream freshness. Do not cache final HTTP responses or build a second provider cache.

### Scheduled jobs

Evolve [`WarmRegistry`, `WarmTask` and `Schedule`](../src/warmup.rs), wired once in [server startup](../src/main.rs). Keep startup, local-calendar and interval triggers, panic isolation and the shutdown token. Add named wake-ups so a single job can respond to several triggers. Register a fixed set before starting; reject duplicate IDs. No arbitrary commands, cron parser, distributed queue or new service.

| Job ID | Normal triggers | Work when due |
|---|---|---|
| `recommend.profile` | Engine ready, changed catalog or model | Coalesce local input work; wake shelves waiting for a usable profile |
| `home.daily-picks` | Local midnight; reconcile at startup | Select up to 24 albums, then record the published selection |
| `home.mixes` | Same | Select up to six summaries; materialize tracklists only when opened |
| `home.new-releases` | Same | Gather and rank one newest-first feed |
| `home.popular` | Same | Gather and filter one feed in chart order |

**When to rebuild.** At startup, after sleep or on a cache miss, check for a compatible result for today's date before doing work. Build only missing, invalid or incomplete shelves. Wake blocked jobs when dependencies become available; retry failures on their own deadlines. A new account or model needs its own selection. An explicit regeneration may replace a same-day edition via the same job path; a visit, pull-to-refresh, client reconnect or provider TTL expiry is not a regeneration request. No manual endpoint is needed for the first rollout.

**What waits until tomorrow.** A play, favorite toggle, scan, enrichment update or chart change can affect tomorrow's selection. It must not change the order or trigger new provider requests for a completed shelf today. If an item becomes unavailable, apply the current availability rules without reranking or backfilling. Check playability again when resolving playback. Security boundaries and opt-out always take precedence.

`cache.prune` is a possible second consumer after the Home pilot. Leave filesystem watch/debounce, renderer discovery, resolver wake-ups and playback loops alone. They have different ownership and timing requirements.

**Execution rules**

1. **Reconcile, don't replay.** The edition key is the server's local calendar date, not a 24-hour interval or a client's clock. If the server missed three nights, build only today. Recompute the next local date boundary on wake and after timezone or clock changes. Use the first valid instant of a date if midnight is skipped; a repeated midnight must not rotate a completed edition twice. Persist timestamps in UTC and use monotonic waits for timeouts. Reject future-dated rows. A retry or result from a previous date cannot publish into today.
2. **Check prerequisites on every attempt.** The current gate eventually runs even when not ready. Instead, skip unavailable work with a reason and wake on engine/profile readiness, successful login or sync. Don't fetch release feeds when disconnected, disabled or lacking a usable profile. Debounce catalog/enrichment bursts. History changes inform the next daily selection, not a rebuild per play.
3. **Coalesce.** One active execution per job. Timers, client misses and notifications use the same service flight, shared through publication and independent of a disconnected HTTP waiter. While running, merge triggers into one pending recheck of the latest inputs. Recheck before starting; a completed edition means no work unless regeneration was explicitly requested. Superseded work cannot publish. Don't hold SQLite, cache or credential locks over network calls or ranking.
4. **Limit work.** Start with one heavy local build at a time on blocking workers and one background provider request at a time. Don't hold the CPU permit while waiting for Qobuz. Use the [metadata prewarm admission path](../src/qobuz/client/metadata.rs), not foreground priority. Its single warming permit rejects excess work: sequence page reads, don't simply wrap today's parallel fetch in prewarm. Defer under load; respect the full shared provider cooldown. No work queue proportional to clients, albums or missed triggers.
5. **Report outcomes.** Distinguish published (including confirmed empty), unchanged, skipped/not ready, deferred, transient failure, denied, superseded and cancelled. For transient failures start with jittered retry at one minute, doubling to 30 minutes, never earlier than provider backoff. Recheck eligibility on retry. A normal trigger must not bypass backoff. Denial invalidates affected data; wait for renewed authorization rather than retrying a rejected session. A panic is a failed attempt, not the end of the schedule.
6. **Bound lifetime.** Start with a 60-second job deadline, measure before tuning. On timeout or shutdown stop admission, signal cancellation, fence publication and await workers within a shutdown budget. Dropping a task handle doesn't stop it. Check cancellation between blocking batches and before committing. A timed-out blocking worker retains its resource permit until it actually exits. Shared provider reads may still serve other waiters.

Persist a bounded last-run record per fixed job ID in a separate `jobs:` namespace of the [existing cache](../src/cache/mod.rs): last attempt, last success, outcome, next due/retry and consecutive failures. Scope retry state to the inputs that failed. Missing records are normal after eviction. Never infer a valid snapshot from a successful job record, or restore a persisted `running` flag. Job records are advisory; jobs must tolerate re-execution after a crash.

### Eligibility and publication quality

Apply these rules before dispatch and again before publication. Security and explicit opt-out take priority over availability. A canonical result is a complete selection eligible for persistence. A provisional result is a temporary, replaceable fallback; it never consumes seen history or marks the job successful.

| Condition | Daily Picks and Mixes | New Releases and Popular |
|---|---|---|
| Recommendations explicitly disabled | Hide both; no scheduled scans, downloads or rediscovery. This deliberately changes the current no-engine fallback on opt-out | Hide both; no work |
| Enabled but model loading or unavailable | No canonical build. On demand only, allow bounded provisional Picks from verified local inputs; no new mixes. Recheck on readiness | Wait for a verified model and profile before serving or building |
| Signed out, rejected or switching accounts | Fence old results first. With a ready model, allow a new local-mode daily selection only from demonstrably clean local inputs; otherwise empty | Hide and stop affected jobs until authorized |
| Library empty or unmappable | Wait if inputs haven't loaded. A complete evaluation with no matches is a valid daily result | No profile means ineligible, not a successful empty feed |
| Required provider input fails or is deferred | A local top-up cannot turn a failed similarity pass into a canonical selection. Keep safe prior results or provisional Picks; retry with backoff. Mix summaries need no provider fetch | Keep safe prior results; don't publish a partial ranking |
| Complete inputs, few or no eligible results | Persist a healthy short or confirmed empty selection until the next local date | Persist the complete result, even if empty |

A missing ID confirmed by the provider or an intentionally skipped optional anchor isn't a failed required read. Propagate the distinction from matching, similarity, paging and scoring instead of collapsing errors to empty lists. A verified change of mode or model may replace a same-day selection; ordinary history and availability changes must not reshuffle it.

### Completed shelf snapshots

Extend the existing `home:` namespace [used by the daily services](../src/api/mod.rs). Use one versioned envelope per canonical shelf and scope, not one per caller. Keep the local date, ordered items or mix summaries, picks signals where applicable, input identity, provider validation times, build time, next date boundary and a stable content revision. Store stable artwork IDs, not projected URLs, signed streams, credentials or response headers. Existing daily rows can be reused only if their dependencies can be verified; otherwise rebuild. Do not reset library, queues, mix links or seen history.

- **Scope.** Include the durable Qobuz cache epoch and authenticated/local mode, algorithm version, and relevant model identity (variant and version). Also capture process-local auth generation and check for session rejection on every read and publish. Invalidate in-flight work immediately on logout, switch, rejection, disable or model change. Never fall back across those boundaries, even during outages. A local-only fallback cannot contain a rejected account's items.
- **Library.** Capture a consistent profile and catalog generation when building. Check for races before publishing; discard and coalesce a retry if the generation changed during the build. Once published, the input fingerprint is provenance, not a live cache key. Don't compare today's ranking with a newly computed profile on each read or restart. `catalog_generation` [starts over on restart](../src/library/store/mod.rs). Verify the durable scope, model, eligibility and date before trusting a stored result. Distinguish profile loading from a confirmed lack of eligible inputs.
- **Limits.** Build up to 50 ranked results per release feed, then slice. Build Daily Picks once at 24 and return prefixes for 1–24. This deliberately changes smaller-limit selection: compare diversity and ordering against the current per-limit algorithm. Preserve the public defaults (10 releases, 6 picks) and Home's limit of 24. Keep the date-derived [mix IDs](../src/mixes/mod.rs) and ordering stable.
- **Age.** Provider freshness governs acquisition, not the lifetime of a completed recommendation. Once published, all four rows are valid for their server-local date only, even if retained for 36 hours on disk. Store original validation times separately from the release response's `updatedAt` build timestamp. Never relabel yesterday's results as today's or extend their life after a failure. Correct the UTC wording for Picks in [OpenAPI](../src/api/openapi.yaml) when implementing; Picks and Mixes already use local dates.

| State on section GET | Behavior |
|---|---|
| Fresh, compatible | Return immediately. No provider work |
| Same-day replacement running | Serve the compatible current edition without waiting for the builder |
| First install, new day, missing or invalid row | Request one eligible build. Allow a short bounded wait on the shared result (initially 250 ms); otherwise return the existing empty shape or safe local fallback, not a cached success |
| Confirmed no matches | Publish a complete empty result with normal freshness. Don't retry on every visit |
| Missing pages, timeout, overload or scoring failure | Keep a compatible same-day row if one exists; otherwise use the cold response. Retry only the failed job with backoff |
| Authorization lost | Suppress affected rows immediately, including cached and late responses; never serve stale on denial |

A build must distinguish complete-but-empty from partial input, unavailable engines and scoring errors. Make those outcomes explicit rather than inferring success from an empty vector or a count of finite scores. Never commit a failed run as a fresh empty shelf. Daily library-only rediscovery remains possible without a model; distinguish provisional output from a healthy selection so a late engine can upgrade it. Don't reroll a healthy short shelf just because the library is small.

**Publication order:** build off to the side, verify current scope, generation, model, date and run ownership at commit, then replace the entire envelope atomically. Coordinate this final step with invalidation so an old run cannot overwrite a newer one. Expose the RAM result before signaling clients; on storage failure keep a valid RAM result and report degraded persistence. Recheck scope before returning. Apply [current membership](../src/api/handlers_library.rs) and [art revision hints](../src/api/artwork.rs) at response time. Never persist those overlays as recommendation truth.

**Daily history counts publication, not views.** Move the seen update out of speculative selection. For Daily Picks only, count each winning canonical publication once per `(scope, local date, ordered selection revision)`, even if nobody opens Home. A provisional row never counts, even if displayed. A legitimate same-day replacement counts its new selection; retries, smaller limits and checks don't. Preserve the [existing soft suppression](../src/dailypicks/mod.rs) of prior-day picks within 30 days, anchor exemption, oldest-seen backfill and small-library relaxation. The separate 72-hour recent-play exclusion keeps its last-resort exception.

The [current seen table](../src/library/store/history.rs) keeps the latest presentation per scoped album. Add a library transaction for the publication marker, monotonic latest-seen upserts and pruning. Use the original publication time, never recovery time. The shelf cache and library are separate databases. Keep a bounded pending record with the committed selection until acknowledged; reconcile pending publications before replacing them or building the next day's picks. Replays after a crash must be idempotent and never move a timestamp backward. If only RAM publication works, attempt the same library transaction and retry in memory; if both stores fail, report degraded history and accept that a restart can lose a presentation. Do not claim exactly-once delivery across two stores.

## Reducing work, not just moving it

**Release-feed budget.** Two feeds × at most three pages × one successful generation gives at most **six page reads per normal day** for an eligible account. Compare that with eight full builds on a continuously active 24-hour day under the current three-hour policy: 48 page reads. Going from 48 to 6 is an **87.5% reduction in this example**, not a measurement or a cap on all Qobuz traffic. Existing flights already share identical client requests.

The tradeoff is deliberate: on an idle but eligible server, today's on-demand release shelves can cost zero; the daily jobs may read six pages so the first visitor doesn't have to wait. Disconnected, disabled or ineligible feeds cost zero. Measure active and idle days separately. Report cache hits, actual upstream attempts including retries, bytes, exceptional rebuilds and Daily Picks matching/similarity separately. Don't trade recommendation quality for a lower call count.

1. **Share local work first.** Use one profile build per catalog generation/model, shared by background and request paths. Share the grouped album embedding pass between Picks and Mixes; batch fallback track reads, preserve deterministic iteration and use a keyed artist accumulator. Keep distinct profile vs. album resolution rules and scan limits. Measure peak memory before retaining vectors beyond a build. A disabled engine must not trigger scans or downloads just to satisfy the scheduler.
2. **Reduce matching and similarity requests.** Resolve known provider IDs, versions and cached matches first. Deduplicate resolved IDs. Try one anchor per direction. Skip the second only if the usable window is full after eligibility, deduplication and exclusions. With 24 picks and three directions, the quota is eight but the draw window is six: at most 18 fresh direction picks precede top-ups. Require six usable candidates, not eight raw results. Check effects on later directions and relaxed backfill too. Preserve seeded direction order, cross-direction deduplication, recent-play suppression and local top-up. Compare the final picks with full fan-out before enabling early stops; changing candidates can change downstream selections.
3. **Read pages deliberately.** Use a fresh-required mode of the [same metadata cache](../src/qobuz/client/metadata.rs) for scheduled acquisition. Join existing refreshes; do not take stale input and mark it freshly validated. Follow provider continuation and raw offsets, stop on confirmed exhaustion, cap at the existing three pages. Require explicit, consistent paging evidence from recorded responses: `has_more` for New Releases, `total` against the raw offset and count for Popular. Don't use the browsing decoder's defaults for missing fields. Missing or contradictory evidence, truncation or zero progress with more promised means incomplete, not exhausted. A nonempty raw page that filters down to zero can still have a successor. The three-page budget is a deliberate depth cap, not proof the feed ended. Preserve newest-first ordering and affinity tie breaks for releases, chart order for Popular and the existing relevance threshold. Only stop early on a full ranked prefix if later pages provably cannot outrank it. Don't assume the first page of New Releases is sufficient.
4. **Keep provider reads separate from daily results.** The [release pages](../src/qobuz/discover.rs) are fresh for 15 minutes. Reuse sufficiently fresh pages across retries and other readers, but don't fetch them again just because that TTL expires after publication. A generation for a new day must not reuse yesterday's ranked row. Defer artwork registration for rejected candidates only if the [trusted registration boundary](../src/qobuz/client/artwork.rs) is preserved.

## Clients and diagnostics

**Invalidate even without a new result.** Today a [background 401](../src/qobuz/client/metadata.rs) can reject a session without changing its auth generation, and [HomeSession](../src/dailypicks/mod.rs) doesn't capture authenticated state. Route rejection, logout, account switch and recommendation disable through a common invalidation path. Fence jobs, reads and pending responses first. Broadcast current `qobuz.status` on account transitions or `recommendations.status` on model changes, then notify removal of affected sections even if no replacement publishes. A grouped library can still contain synced Qobuz rows. Local mode must exclude affected candidates, history-derived seeds, profile inputs and mixed-version metadata, or return empty until clean inputs exist.

Scope all personalized client keys and pending requests by verified server, account epoch and effective eligibility, including daily picks, mixes and mix detail. In particular, replace the [unscoped web keys](../web/src/components/useHome.ts) and Flutter path-only Home disk keys (`tacet-mobile/lib/core/api/tacet_client.dart`). On invalidation, cancel old requests, remove incompatible memory and disk entries and clear visible rows, not just mark them stale. Reject late completions and reverify before restoring persisted results on reconnect. If this cannot be guaranteed for a shelf, don't persist it on clients.

Keep `GET /api/v2/home` and the independent section URLs and response shapes. Add a global, non-zone SSE event on `/api/v2/events` after publication, for example:

```text
event: home.updated
data: {"sections":["new-releases","popular"]}
```

Batch affected section IDs. Notify on the first usable result, edition rollover (even if the winners are identical) and content or availability changes, not every timestamp update. Invalidate the previous date at the boundary even if the new build fails. Use the server's date and next boundary, not device midnight, to expire client entries. Supply this metadata with the manifest and shelf responses; revalidate with the server before restoring a row of uncertain date. Use the event as a hint, not a data transport. [Web/desktop](../web/src/components/useHome.ts) and Flutter (`tacet-mobile/lib/features/home/home_screen.dart`) should refetch visible affected sections and mark inactive ones stale. Keep compatible same-day content while revalidating; drop incompatible account or date data immediately. Invalidate old in-flight responses so an empty first fetch can't overwrite a subsequently published result. Reconcile on reconnect/resync, foreground and existing five-minute visible refreshes in case events are lost. Don't persist a provisional empty across a readiness change. Align Flutter's `onRecommendStatus` handling with [web readiness invalidation](../web/src/hooks/useTacet.ts), including daily picks, mixes and releases. Update OpenAPI, fixtures and both clients together; no new mandatory response fields or polling protocol.

Expose proposed `GET /api/v2/diagnostics/jobs` with the same loopback-only, no-forwarding and `no-store` rules as [cache diagnostics](../src/api/mod.rs). Per fixed job: status, last attempt/success, next due/retry, duration, outcome, failures, snapshot age, item count and persistence health. Instrument candidate counts, pages contributing winners, stage durations, hits, joins, deferrals, provider attempts including retries and bytes. Attribute actual requests to the flight producer, not every waiter; never subtract global counters during concurrent traffic. No raw errors, keys, account identifiers, titles, search terms, paths or tokens. Defer manual run controls and a settings screen.

## Rollout and acceptance

1. **Baseline first.** Record cold, warm, post-restart, post-sync and idle runs on a fixed catalog/model/history, fixed clock and recorded or synthetic provider fixtures. Measure server-side section latency separately from client paint and image downloads. Compare identical workloads with one and four callers. Report requests/day as well as requests/visit. Keep private fixtures out of the repository.
2. **Optimize inputs.** Ship equivalent local changes first. Compare ordered IDs at both 6 and 24 picks across multiple days, coverage, per-direction and artist diversity, fresh vs. relaxed repeats, local/provider balance, memory and provider costs. Keep adaptive strategies off until measured against full-depth results. Don't lower relevance thresholds to fill shelves.
3. **Extend the runner.** Migrate the two current warm-ups without changing daily rotation. Add job diagnostics and fake-clock tests before enabling daily release jobs. Verify that old and new runners never run the same work concurrently.
4. **Pilot one feed, then two.** Add snapshot reads and client notification handling together. Start with New Releases at local midnight, then add Popular. Compare quality, morning readiness and daily traffic against the current on-demand baseline. Roll back per job to on-demand builds through the same service, keeping scope and expiry checks intact.

| Test | Acceptance target (not measured) |
|---|---|
| Warm Home | Per recommendation section p95 under 50 ms server-side on the reference workload; zero upstream requests attributable to the visit |
| Four clients plus midnight trigger, including cancelled first waiter | One successful build per eligible shelf, scope and local date absent exceptional invalidation; no duplicate provider flights or seen updates |
| Warm restart, evicted row, corrupt envelope, several missed nights | Reuse compatible valid results with no upstream work; catch up only today's missing shelves, never replay missed dates |
| Active and idle day replay | At most six release-page reads for one normal build of both feeds, independent of visits; zero if ineligible. Verify reduced attempts on the continuously active fixture and report idle cost |
| Midday plays, favorites, rescan, profile rebuild, provider expiry and pull-to-refresh | Same four ordered selections, live library state, no new recommendation fetches; next edition uses updated inputs |
| Missing flags/totals, truncated or zero-progress pages, fully filtered raw pages | Ambiguous inputs never displace a good row; valid continuation still followed |
| Provisional upgrade, same-day replacement, crash between stores, out-of-order replay | Only canonical revisions count, once each; latest-seen never regresses |
| Background 401 without generation change, synced catalog rows, warm Flutter disk, visible web rows and late response | All affected results disappear, no dirty local fallback or old response restored |
| Slow generation, partial pages, 429, transient errors, valid empty | Other shelves publish independently. Retry only failed work, honor cooldown, never serve yesterday as today, distinguish failure from no matches |
| Logout, rejection, model switch, catalog change or midnight during a build | Obsolete work cannot publish or leak; no prior-account fallback; successful daily rows stable within the day |
| DST, different client timezones, clock changes, dependency not ready, panic, shutdown | One effective rotation per server-local date, including 23- and 25-hour days; no busy loops, stuck jobs or unbounded shutdown |
| Playback and browsing during warming | Foreground capacity remains available; compare latency and playback errors with warming disabled |
| Open web/desktop and Flutter clients | Independent rendering, targeted updates, no stale overwrite, recovery after missed events |

The first milestone is a measured improvement to Home, not a general automation product. A new continually changing For You shelf, prebuilding mix tracklists, warming every Discover filter, migrating unrelated workers and a user-configurable scheduler are outside this proposal.
