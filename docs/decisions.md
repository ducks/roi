# Decision log

Significant architectural and methodological choices, with the reasoning
and the alternative that was rejected. Dates are when the decision was made.

## 2026-12-09

### D1. contributionsCollection is the source for period totals

GitHub offers three ways to count a year of commits and they disagree. For
`ducks` over 2026-01-01 to 2026-12-09, `contributionsCollection` reports
8,545 while `search/commits` reports 10,057 with `incomplete_results: true`.

Chose `contributionsCollection`. The Search API counts commits across all
branches and forks, double-counting the same work, and paginates only to
1,000 results so the total cannot be verified by enumeration. The Events
API was also rejected: it returned 12 days of history, which cannot support
a year-over-year comparison.

Consequence: commit totals exclude non-default-branch work and commits
authored under an unlinked email. Documented as a limitation rather than
patched over, because the alternative is a number that cannot be reproduced.

### D2. Owner commits and repository commits are separate metrics

Both are collected per repository, the first with a GraphQL author filter on
the developer's node id and the second without. They are never summed and
never substituted for one another.

Rejected: reporting repository totals as developer activity. A repository
receiving 500 commits does not mean its owner authored 500.

### D3. Coverage is a type, not a nullable number

`Coverage` distinguishes observed zero, complete, partial, unavailable,
unsupported and unresolved attribution. A metric value carries one.

This exists because the reference account has all of these states at once:
a genuine zero on npm (one package, published 2016), genuinely unavailable
historical download data on crates.io, and known-truncated data from
GitHub's 100-repository cap. Collapsing them all to `0` or `null` would
misreport two of the three. `Coverage::merge` takes the most pessimistic
input so a metric is never shown as more complete than its weakest source.

### D4. Growth from a zero baseline has no multiplier

`Ratio` is an enum with a `FromZero` variant carrying only the absolute
change. There is no code path that divides by a zero baseline.

Rejected: reporting "undefined", "infinite" or a percentage. Zero to twelve
packages renders as "new (+12)". This matters because the headline question
invites exactly this error: a developer with no 2025 packages and twelve in
2026 has not become an infinitely better engineer.

### D5. Confidence is derived from evidence, with corroboration

`IdentityLink::from_evidence` takes the strongest standalone confidence of
its evidence, and promotes two or more independent `Inferred` signals to
`StronglySupported`. A matching username alone yields `Ambiguous` and never
counts toward a headline number.

Grounded in real cases from the reference account:

- crates.io returns `github_username_matches: true` alongside a GitHub
  avatar URL containing the numeric user id 868959. The id makes the claim
  checkable, so this is `Verified`. An assertion without an id is only
  `Inferred`, because it is a claim about a string.
- `whoami-cli` on crates.io declares a repository under a different GitHub
  account belonging to the same person. Repository-URL matching alone fails
  here, so explicit user-supplied mappings are a first-class input.
- Four crates declare no repository at all, so they are reachable only
  through registry ownership, which is `StronglySupported`.

### D6. Commit events are aggregates, not one row per commit

`EventPayload::Commit` carries a `count` and an optional `repository_total`.
`Event::weight()` returns the count.

GitHub returns commit totals per repository and period. Fetching 8,545
individual commits to count them would cost thousands of requests for a
number the API already provides. The aggregate keeps the event model honest
about what was actually observed.

### D7. Bot authorship is recorded on the event

In the reference account, all three most recent releases of
`ducks/replaybook`, out of 43, were authored by `github-actions[bot]`.

So "releases published" largely measures a configured pipeline rather than
per-release human effort. `Actor::is_bot` is set from the platform's own
type where available, with a login-shape fallback. Excluding bots is a
user-visible choice, not a silent default, because both views are
legitimate: the pipeline is real engineering, it just is not repeated effort.

### D8. Year-to-date alignment anchors on calendar date

`Period::year_to_date` truncates to the same month and day in each year,
rather than the same day-of-year number.

Day-of-year misaligns across a leap year: day 100 of 2024 and day 100 of
2025 are different calendar dates. Anchoring on month and day keeps
"Jan 1 to Dec 9" meaning those dates in every year. The residual one-day
difference in a leap-year window is absorbed by a one-day tolerance in
`PeriodPair::alignment`, which classifies it as `YearToDate` rather than
`Mismatched`. A Feb 29 anchor falls back to Mar 1 in non-leap years.

Periods are half-open, `[start, end)`, so an event at midnight on Jan 1
belongs to exactly one year.

### D9. Download counts are snapshots, never period metrics

crates.io exposes lifetime downloads per version with no historical series.
`EventPayload::CumulativeSnapshot` records such readings with a collection
date, and the metric catalog marks period comparison of downloads as
unsupported until ROI has accumulated its own snapshot history.

Rejected: presenting lifetime totals in a 2026 column. That would read as
2026 activity when it includes every download since publication.

### D10. Language breadth is weak evidence and labelled as such

`repository.languages` returns current bytes per language. For
`ducks/replaybook` it reports Python ahead of Rust, which describes the
repository today and says nothing about which year that code appeared.

Kept as a metric because it is the only available signal, but the catalog
entry states it is current-state data. `ecosystems_entered`, derived from
first-ever publication dates per registry, is the stronger breadth signal
because publishing is a dated, deliberate act.

### D11. Registry discovery is bidirectional

crates.io and npm expose owner-to-package listings. PyPI does not: there is
no JSON API from maintainer to projects, and the user page is HTML only.

So discovery runs both directions. Registry-to-repository where an owner
listing exists, and repository-to-registry by reading manifests
(`Cargo.toml`, `package.json`, `pyproject.toml`) from the developer's
repositories and confirming the package points back. Verified that
per-path manifest probing works against the GitHub contents API.

Rejected: scraping the PyPI user page. Fragile and discouraged by the
platform.

### D12. The metric catalog is data

Each metric declares its id, dimension, direction, definition, provenance
and limitations in `roi-metrics::catalog`. Report templates render that
text rather than restating it.

A test asserts every metric has non-trivial definition, provenance and
limitation text. It has already caught one metric shipped with a
throwaway caveat. `Direction` marks metrics where an increase is not an
improvement, so the report cannot colour every rise green.

Unimplemented metrics stay in the catalog with `implemented: false`, so
they surface as `Unsupported` rather than vanishing.

### D13. No aggregate productivity score

There is no field anywhere that combines dimensions into one number. The
seven dimensions are reported separately and may disagree. Resolving a
disagreement between commit volume and delivery evidence is the reader's
job, and manufacturing a weighted score would hide exactly the tension the
project is trying to surface.
