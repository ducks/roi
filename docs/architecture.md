# Architecture

## Pipeline

```text
Data sources
    |
    v  adapters: collect and normalize, never score
Raw observations
    |
    v  roi-identity: evidence and confidence
Identity resolution
    |
    v  roi-core: versioned event model
Normalized events
    |
    v  content-derived ids, release association
Deduplication and attribution
    |
    v  roi-metrics: catalog-driven
Metric calculation
    |
    v  equivalent periods, coverage-aware
Period comparison
    |
    v  roi-report: Markdown, JSON, CSV
Report generation
```

## Crates

Collection, normalization, identity resolution and metric calculation are
all independent of any front end. The CLI and the web application consume
the same crates, which is what makes a web report reproducible from the
command line.

| Crate | Responsibility | Depends on |
|---|---|---|
| `roi-core` | Events, periods, coverage, confidence. No I/O. | nothing in ROI |
| `roi-storage` | SQLite persistence, migrations, incremental state | core |
| `roi-sources` | Source adapters and the shared HTTP client | core |
| `roi-identity` | Evidence-based identity resolution, overrides | core, sources |
| `roi-metrics` | Metric catalog, comparison arithmetic | core |
| `roi-analysis` | Release association, report assembly, collection stages | core, metrics, storage |
| `roi-report` | Markdown, JSON and CSV rendering | core, metrics, analysis |
| `roi-cli` | Command line interface | all |
| `roi-web` | Axum web application (not yet implemented) | all |

`roi-core` deliberately has no HTTP client and no database. It defines
what an observation *is* so every other crate agrees.

## The event model

A normalized event records something observed with enough provenance to
explain where it came from.

```rust
struct Event {
    id: String,              // content-derived, so collection is idempotent
    schema_version: u32,
    kind: EventKind,
    occurred_at: DateTime<Utc>,   // when it happened, not when collected
    platform: SourcePlatform,
    source_id: String,
    actor: Option<Actor>,         // carries is_bot
    project: Option<String>,
    payload: EventPayload,
    attribution: Confidence,
    evidence: Vec<Evidence>,
}
```

**Content-derived ids make collection idempotent.** The id is derived
from platform, kind, source id and timestamp, deliberately excluding
collection time and confidence. Re-collecting an observation, or
re-resolving its attribution, updates the existing row rather than
inserting a duplicate. This is what makes a collection run resumable.

**Commit events are aggregates.** GitHub reports commit totals per period
rather than individual commits, so `EventPayload::Commit` carries a
`count` and `Event::weight()` returns it. Fetching 8,552 individual
commits to count them would cost thousands of requests for a number the
API already provides. Any total therefore sums weight, not rows.

**Cumulative readings are not events.** A lifetime download total
describes the moment of collection, so it goes to a separate table with a
collection timestamp. A period query cannot pick it up by accident.

## Adapter interface

Each adapter declares its own capabilities: authentication requirement,
historical coverage, supported event kinds, rate limits, pagination
behaviour, completeness notes and attribution notes. Reports render that
self-description rather than hardcoding knowledge about each source.

Adapters collect and normalize. They never compute productivity figures,
so a new source cannot invent its own definition of a metric.

**Partial failure is the normal case.** `CollectionOutcome` has no error
variant. A failure records `Unavailable` coverage and the run continues,
because one dead registry must not prevent a report.

## Storage

SQLite behind a narrow API, so PostgreSQL could replace it later. Callers
never see `rusqlite` types.

Migrations are forward-only and embedded at compile time, so a released
binary carries its own schema. Each migration runs in one transaction:
either the whole schema change lands or none of it does, so a failure
cannot leave a half-built schema that the next run would skip.

WAL mode is enabled so the web application can read while a collection
job writes. Foreign keys are enabled explicitly, since SQLite defaults
them off and the schema relies on cascading deletes.

Key tables:

- `events` — normalized observations, keyed by content-derived id
- `cumulative_snapshots` — dated readings of lifetime counters
- `source_coverage` — what each source provided per period
- `identity_links` — associations with evidence and confidence
- `collection_cursors` — resume points for incremental collection
- `report_snapshots` — immutable reports, so a shared URL does not change

Coverage lookup matches an exact window first, then the narrowest
collected window that fully contains the requested one. Collecting all of
2025 does cover January to December 9 of 2025, so a report asking for the
shorter window is not told the data is missing. A narrower collection
never vouches for a wider query.

## Security

Registry metadata is untrusted input. A package can declare any
repository URL it likes.

- **SSRF protection.** Any URL derived from fetched data is validated
  before use. Loopback, private ranges, link-local, carrier-grade NAT,
  IPv4-mapped IPv6 loopback, the cloud metadata endpoint, non-HTTP
  schemes and embedded credentials are all rejected.
- **Bounded retries** with exponential backoff capped at 30 seconds.
  `Retry-After` and GitHub's `x-ratelimit-reset` are honoured.
- **Request timeouts** and a redirect limit, since each hop is a fresh
  chance to be sent somewhere unintended.
- **Secret redaction** applied to error text before logging, because an
  error body can echo a request header.
- **Tokens from the environment only**, never a command-line argument,
  because arguments appear in the process list and shell history.
- **Templates escape by default** via askama, since repository
  descriptions and package names reach the browser.

## Testing

Tests never touch live third-party APIs, so CI needs no credentials and
cannot be broken by a registry outage.

Wire-format tests parse responses captured verbatim from the real APIs,
chosen for the cases that break naive handling:

- null `repository` fields on crates.io
- PyPI releases with an empty file list, which have no upload timestamp
- npm synthetic `created` and `modified` keys in the time map
- npm `repository` as either a string or an object
- GraphQL errors arriving with HTTP 200
- a saturated 100-repository breakdown
- a crate declaring a repository under a different account

Invariant tests cover period boundaries, leap-year alignment,
zero-denominator comparisons, missing versus zero data, idempotent
re-collection, release deduplication across channels, monorepo
separation, attribution confidence, bot filtering, and JSON round-tripping
of absent values.

Several of these were written because a test caught a real bug:
`MetricValue` used a NaN sentinel until a round-trip test found that NaN
serializes to JSON null and then fails to deserialize, which would have
silently broken report snapshots.

## Known gaps

- `roi-web` is not implemented.
- Repository-level maintenance metrics are not wired into collection, so
  the maintenance dimension is unanswered. The author-filtered
  per-repository query exists and is tested in the adapter.
- PyPI and npm manifest-based discovery are not implemented.
- The quality dimension collects no CI or revert data.

The metric catalog declares unimplemented metrics with
`implemented: false`, so they appear in reports as unsupported rather
than vanishing.
