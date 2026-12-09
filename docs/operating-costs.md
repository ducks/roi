# Operating cost estimates

Derived from a real collection, not from guesses. The reference account
has 157 repositories and 28 published crates, which is a heavy account
rather than a typical one.

## Measured baseline

One full collection of `ducks` across three periods, 2024, 2025 and 2026
year to date:

| Measure | Value |
|---|---|
| GitHub API requests | 634 |
| Wall clock time | about 135 seconds |
| Events stored | 1,171 |
| Repository rows | 158 |
| Database size, one account | 1.4 MB |

Request cost scales with **repository count**, not with commit volume,
because the dominant term is one author-filtered query per repository per
period.

```text
requests ≈ 1 + ceil(repos / 100) + periods + (repos × periods) + repos
```

| Repositories | Requests, 3 periods |
|---:|---:|
| 5 | 25 |
| 25 | 105 |
| 157 | 634 |
| 500 | 2,009 |

GitHub's authenticated budget is 5,000 requests per hour. So one hour
buys roughly 190 small accounts, or about 7 accounts the size of the
reference account.

## Projected scale

Assuming a mix weighted toward small accounts, averaging 25 repositories
and therefore about 105 requests each.

| Developers | Requests | API hours at 5,000/hr | Collection time, 1 worker | Database |
|---:|---:|---:|---:|---:|
| 10 | 1,050 | 0.2 | about 5 minutes | under 10 MB |
| 100 | 10,500 | 2.1 | about 1 hour | about 60 MB |
| 1,000 | 105,000 | 21 | about 9 hours | about 600 MB |
| 10,000 | 1,050,000 | 210 | about 4 days | about 6 GB |

Collection time assumes roughly 20 seconds per average account with one
worker, scaled from the measured 135 seconds for a 157-repository
account. Several workers shorten wall clock time but do not reduce API
hours, which are the binding constraint.

Database figures scale from the measured 1.4 MB and are dominated by
events and repository language rows.

## What this means in practice

**The API quota is the limit, not the hardware.** At 10,000 developers
the service needs about 210 hours of a single token's quota, so roughly
nine days of continuous collection. Storage and CPU are not close to
being a problem on a modest server.

**Caching matters more than throughput.** A cache-first lookup, a
freshness window and a refresh cooldown are what keep repeat visits from
consuming quota. Those are implemented; a popular report costs nothing to
serve again.

**Large accounts are disproportionately expensive.** A 500-repository
account costs as much as 19 small ones. A configurable collection budget
with explicitly reported truncated coverage is the right control, and the
coverage machinery to report it honestly already exists.

**Unauthenticated collection is not viable.** GitHub allows 60 requests
per hour without a token, which is a quarter of what one small account
needs.

## Assumptions and omissions

- Registry requests are excluded. They are small and unauthenticated:
  one owner listing plus one request per package, roughly 30 requests for
  the reference account.
- Request estimates assume no cache hits. In practice an incremental
  refresh re-collects only the current period, cutting roughly two thirds
  of the per-account cost.
- No paid services are assumed. Every source in scope is free to read
  within its published limits.
- Secondary rate limits are not modelled. GitHub applies them to
  concurrent and rapid requests independently of the hourly quota, which
  is why collection is paced and concurrency is bounded.
- Figures come from one account on one machine. They establish the order
  of magnitude, not a precise forecast.
