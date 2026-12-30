# Documentation Index

Design and research notes for `tacet`. User-facing setup and configuration live in the [project README](../README.md).

| Document | Status | Contents |
|---|---|---|
| [api-client-parity.md](api-client-parity.md) | API v2 | Coordinated upgrade, client responsibilities and contract checks |
| [qobuz-caching-v2.md](qobuz-caching-v2.md) | API v2 revision 2 | Shared Qobuz metadata and artwork caches, client ownership, rollout and acceptance tests |
| [scheduled-jobs-and-home-recommendations.md](scheduled-jobs-and-home-recommendations.md) | Implementation and rollout | Reusable job scheduling, four daily Home shelves, recovery and provider-call budgets |
| [internet-radio.md](internet-radio.md) | Implemented design | Live broadcasts, station search, location privacy, playback and saved stations |
| [unified-recommendations.md](unified-recommendations.md) | Current architecture | How `tacet-rec` reranking, the `tacet-resolver` enrichment service, radio, and discovery shelves fit together |
| [recommendations-and-radio.md](recommendations-and-radio.md) | Design record | Original research and live-API verification for Track/Artist/Album Radio and autoplay |
| [device-management.md](device-management.md) | Implemented design | Hide / private / rename / re-icon per-device settings and device identity model |
| [multi-room-research.md](multi-room-research.md) | Shipped; kept as decision record | Per-protocol grouping decision (Linkplay multiroom, Songcast, Cast groups) |
| [cast-group-capabilities.md](cast-group-capabilities.md) | Shipped; historical research | Google Cast group capabilities, mDNS anatomy, and network survey |

Regenerating the recommendation model bundle manifest (`docker/model-manifest.json`):

```bash
python3 scripts/gen_bundle_manifest.py
```