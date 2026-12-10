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

## 2026-12-09, public service

### D14. Accounts are keyed on the provider's numeric id

`canonical_accounts` has a unique constraint on
`(platform, provider_account_id)`, not on the username. Logins are stored
separately in `account_login_history`.

A GitHub user can rename at will, and a released handle can be claimed by
someone else. Keying on the username would create a second developer on
every rename, inflating the dataset, and would let a reused handle inherit
another person's history. Tests cover both cases.

Old URLs keep working because login history is searched when the current
login does not match.

### D15. Jobs are claimed with a lease, not a flag

`jobs.leased_until` holds a timestamp. A job is claimable when pending, or
when running with an expired lease.

A boolean `running` flag strands work permanently if the worker dies: the
row looks busy forever and nothing reclaims it. A lease means a crash
costs at most the lease duration. The claim is a conditional update, so two
workers cannot both win the same row.

Deduplication uses a unique partial index over live states only, so
concurrent visitors share one job while a completed job still allows a
later refresh.

### D16. API budget is reserved before requests are issued

`BudgetTracker::reserve` increments a central counter and refuses when the
reservation would exceed the limit.

Counting usage after the fact lets several workers each believe they have
budget and collectively overshoot. Reserving first makes the overshoot
impossible. The provider's own reported remaining count overrides the local
tally, because another client may share the token and the provider knows
better.

### D17. One dead registry does not erase another's data

Registry coverage is merged specially: a metric stays usable when at least
one registry succeeded, and the coverage note names the registries that did
not contribute.

Taking the most pessimistic state across all registries, which is correct
within a single source, made every delivery metric unusable in the real run
because PyPI is unsupported. PyPI being unqueryable does not make collected
crates.io publications unknown.

### D18. Zero-baseline accounts are a population, not an exclusion

`Eligibility::ZeroBaseline` counts toward a metric's population but
contributes no multiplier, and the aggregate reports the count separately.

The alternatives are both wrong. Dropping them hides real new activity and
biases the sample toward developers who were already active. Assigning an
arbitrary multiplier invents data. "Twelve developers published their first
package" is a finding; "twelve developers improved infinitely" is not.

### D19. Medians, with the mean shown beside them

Aggregates report median, interquartile range and distribution. The mean is
computed and displayed only to expose skew.

Verified on seeded data: seven accounts with one outlier at 500x produced a
median of 2.5x and a mean of 74.0x. Quoting the mean would describe one
account and misrepresent the other six. `Distribution::is_skewed` flags the
gap so the page explains it rather than hiding it.

### D20. A population floor before publishing anything

`MIN_POPULATION` of 5 for an aggregate, `MIN_COHORT` of 10 for a
cohort-filtered figure. Below the floor, nothing is shown and the page says
the study is still collecting.

A median over three people describes those three people. A cohort figure
combines a metric with self-reported context and is far more identifying,
hence the higher floor.

With the real one-account dataset this means the research page publishes
nothing, which is the honest output rather than a failure.

### D21. The collector lives in a shared crate

`roi-analysis` owns collection, metric assembly and configuration.
`roi-cli` and `roi-web` both consume it.

A web report must be reproducible from the command line, which is only true
if both run the same code. Two implementations would drift, and the
divergence would show up as a report that cannot be reproduced.

### D22. Provenance is written once

`account_provenance` uses `ON CONFLICT DO NOTHING`.

A visitor-submitted account must not be silently upgraded to look like a
volunteer, and an owner-submitted record must not be downgraded by a later
anonymous search. Both directions are wrong, so the first write wins and is
never overwritten.

### D23. Snapshots are withdrawn, not recalculated

A published research snapshot stores its results and can be marked
withdrawn. It is never recomputed in place.

A citable finding must not change under a reader's feet, so growth in the
dataset cannot alter it. But a removal request or a serious methodological
error must be able to retract it, and retracting is honest where quietly
substituting a new number is not.

### D24. Static assets are embedded and HTMX is vendored

CSS, JavaScript and HTMX are `include_str!`-ed into the binary and served
from `/static`.

A CDN script tag on every page is both a supply-chain dependency and a
privacy leak, telling a third party who reads which report. Embedding also
means one binary deploys with no asset directory to keep in sync. The
resulting Content-Security-Policy can be `default-src 'self'`.

### D25. Share text states observations, never causes

`share_description` renders "Observed between 2025 and 2026: commits
authored 6.3x" and a test forbids the words that would make it a causal
claim.

"AI made me a 6.3x developer" is the headline this project exists to
interrogate, and generating it automatically would be asserting the
conclusion the data cannot support.

### D26. The account directory lists everyone, without metrics

`/directory` lists every analyzed account rather than only those whose
owners opted in.

The initial implementation was opt-in only, on the reasoning that listing
people who were merely searched for publishes other people's search
history. The counter-argument prevailed: ROI's figures are derived
statistics it computed, not republished GitHub content, and the data
behind them is public. An opt-in directory with no opt-ins is also an
empty page that provides no evidence the dataset is real.

Three constraints keep this from becoming the thing the brief rules out.

No metric values appear in the listing, because a sortable column of
multipliers beside names is a leaderboard, and "rank developers
competitively" is an explicit non-goal. The page says so on itself.

`robots.txt` disallows `/directory`, so it is reachable by link but does
not surface on a search for someone's name. Individual reports remain
indexable, since a developer may want to share theirs.

Every row is labelled with how the account entered the dataset, and the
default label is "public-data analysis". Verified ownership and research
participation are shown only when actually present, so the listing cannot
imply consent that was never given.

Removal is verified to drop an account from both the listing and the
count on the next request.

### D27. Repository manifests supply the reciprocal attribution signal

`GitHubAdapter::root_manifests` reads each repository's root tree and
keeps the package manifests. A gemspec names its gem in the filename, so
no further request is needed to learn what the repository declares.

This closes a real gap found live. The gem `yaml-janitor` declares
`github.com/ducks/yaml-janitor`, a repository the developer owns, but a
package declaring a repository is one signal and D5 never promotes a
single inferred signal. The repository's `yaml-janitor.gemspec` declares
the gem back, which is an independent second signal and exactly the
corroboration the confidence rule was designed to reward.

Before this, the gem was correctly refused as `Inferred`. After it, the
same gem is attributed as `StronglySupported` on evidence rather than on
a relaxed rule.

Cost is one request per repository, the same order as the release pass.
The tree is read once rather than probing each candidate path, so adding
further ecosystems costs nothing extra.

### D28. A registry's own prerelease flag beats the string heuristic

`PackageVersion::prerelease_override` carries a registry's explicit
statement, and `is_prerelease` prefers it over parsing the version
string.

RubyGems reports prerelease status directly. Inferring it from a hyphen
is a heuristic that is wrong for unconventional schemes, and discarding a
registry's own answer in favour of guessing would be perverse. Registries
that say nothing keep the heuristic.

### D29. The directory shows a period count, not a multiplier

Each directory row carries commits in the comparison period and how many
catalog metrics the account has comparable data for.

A directory with no numbers gives a visitor no sense of whether an
account is worth opening. But a change multiplier beside a name is a
ranking, which is a stated non-goal, so the figure shown is the raw
period count instead. "Metrics covered" is labelled on the page as
coverage rather than achievement, because an account with thin public
history scores low regardless of how much its owner did.

Missing data renders as "not available" rather than zero, consistent
with D3.

### D30. External repositories are discovered from two sources

Repository discovery uses `ownerAffiliations:[OWNER]`, so it sees only
repositories the developer owns. External contributions were therefore
reported as a confident observed zero about data that was never
collected, which is precisely the failure `Coverage` exists to prevent.

Found by the account owner noticing the number was wrong, not by a test.
Fixtures cannot catch a question that is never asked.

Two sources are now combined, because each misses what the other finds.

`commitContributionsByRepository` names repositories where commits landed
on the default branch. For the reference account this found 3 external
repositories in 2026.

Pull request search finds work contributed to someone else's project that
never reached their default branch. This found 11 more, including 62
commits to one repository and 56 to another, all of it employment work
that the commit breakdown could not see. For many developers a merged
pull request is their only external contribution, so this is necessary
rather than an optimisation.

The search API is capped, so a saturated result is recorded as a lower
bound rather than presented as complete.

### D31. A zero-commit attribution row is not a contribution

`repositories_touched_in` requires `weight > 0`.

Attribution is queried for every repository the developer was ever
active in, across every period. A repository they contributed to in 2025
still gets a 2026 query, which correctly returns zero. Counting that row
would report a contribution in a period where none happened, which
inflated the external count from 14 to 23 before the filter was added.

### D32. Private repositories are excluded at collection, not at display

Both GitHub queries that can name a repository now request `isPrivate`,
and private ones are dropped before an event is built. `put_repository`
additionally rejects a private record with an error rather than storing
it.

This fixed a real leak. Pull request discovery (D30) used an
authenticated token, which sees private repositories, and the reference
account's report named six private employer repositories along with
commit counts in them: 62 to one, 56 to another. The brief forbids
exactly this, and the first implementation did it within an hour of the
feature being added.

Filtering at display would have been wrong. A name that is stored can be
leaked by a future query, an export, a log line or a backup, and every
one of those would need the same filter. A name never written cannot
leak, so the check sits at the boundary and the storage layer refuses
as a second line of defence.

Private contributions are counted and disclosed as a report limitation,
so a developer who works mainly in private is explained rather than made
to look inactive. 306 were excluded for the reference account once
search pagination was complete (D34).

Three independent paths can introduce a repository name, and all three
are filtered: the contribution breakdown and pull request search both
request `isPrivate` and drop private results, and owned-repository
discovery asks GitHub for `privacy: PUBLIC`. The loop that stores them
skips any private record that arrives anyway, rather than erroring,
because one unexpected private repository must not abort a whole
collection. The storage layer still refuses outright as a last line.

The purge was done by rebuilding the database rather than deleting rows.
A targeted delete risks missing a table, and recollection is cheap.

### D33. Pull request search pages rather than reading one page

`pull_request_repositories` follows `pageInfo` cursors instead of taking
the first 100 results.

Found by the account owner noticing a specific public repository was
missing. The reference account opened 651 pull requests in the
comparison period, and the first page covered only 8 repositories,
because results arrive newest-first and a developer's recent activity
concentrates in whatever they are working on now.

The systematic bias is the point: a single page over-represents a
developer's busiest repositories and under-represents the occasional
contribution to someone else's project, which is precisely the activity
the external contributions metric exists to measure. Paging raised the
external repository count from 10 to 17 and the excluded private count
from 78 to 306.

GitHub's search API refuses to return results past 1,000 per query. See
D34 for how that limit is avoided rather than accepted.

### D34. A period that exceeds the search limit is split, not truncated

`pull_request_repositories` asks for a window's result count first. A
window at or above the 1,000-result limit is halved and each half
queried separately, recursively, until every sub-window fits.

Accepting the limit would have meant silently losing the tail for any
prolific period, and silently is the problem: the metric would look
complete while missing exactly the long-tail contributions it exists to
measure. The reference account sits at 651 for its busiest year, so
nothing is lost today, but a design that only works below a threshold
nobody checks is a bug waiting for a more active account.

Splitting by time rather than paging deeper works because each query
carries its own 1,000-result allowance. Verified against the live API:
a full year returned 651, and its two halves returned 291 and 360,
summing exactly with no gap or double-count at the boundary.

Search runs against a separate quota from the main API, so the extra
count queries are close to free.

A single day that still exceeds the limit cannot be split further, and
is reported as truncated. That requires more than 1,000 pull requests in
one day.

### D35. A dimension with no metrics reads worse than no dimension

Engineering breadth rendered its caveat about language detection
followed by "no metrics in this dimension were collected in this run".
Both breadth metrics were declared in the catalog but never wired into
report assembly, so a reader got a warning about a number that was not
there.

The data was already collected. 522 language rows across 147
repositories, and registry first-publication dates on every package.
Only the assembly step was missing.

`ecosystems_entered` was also changed from higher-is-more to neutral. A
registry can only be entered once, so a developer who entered one last
year and none this year has not regressed, and rendering that as a
decline would be wrong. The limitation text says so, and the drill-down
shows it.

`languages_used` keeps a `Partial` coverage state whenever it is
non-zero, naming the byte threshold and stating that GitHub reports
current bytes rather than what was written during the period. The number
is the best signal available and is worth showing, but it must never be
mistaken for historical evidence.

### D36. The language threshold is applied per repository

`languages_used_in` judges a language's share within each repository and
counts how many repositories it clears, rather than measuring its share
of a developer's total bytes.

The global version was wrong and the account owner caught it: the metric
reported 3 languages for someone who works in six. One large Rust
project was 64% of all bytes, which pushed everything else toward the
floor. Nix sat under 1% globally despite appearing in 78 repositories,
and Ruby under 3% despite 19.

Breadth is about how widely a language is used, not how many bytes it
accounts for. A global share measures the latter and calls it the
former. Per repository, the count went from 3 to 15 and includes every
language the owner named.

The threshold still earns its place within a repository. Nix clears 5%
in 11 repositories and falls below it in 73, which is a `flake.nix`
beside a project written in something else. That is exactly the
"generated config file is not adoption" rule, applied where it is
meaningful rather than where one big project drowns it out.

### D37. A measured value with no valid comparison is still worth showing

`MetricRow::has_standalone_value` distinguishes "measured, but the two
periods cannot be compared" from "not collected". Renderers show the
former as a figure labelled `snapshot` rather than dropping it.

Three dimensions rendered their caveat text followed by "no metrics in
this dimension were collected", which was false in every case. Quality
had a real zero, adoption had 6,751 measured downloads, and efficiency
had 17 measurable projects. All three were filtered out by a single
`is_comparable()` check that conflated two different things.

Lifetime downloads are the clearest case. The total is a real
measurement of the collection instant. Comparing it across periods
would be meaningless, but discarding it tells the reader nothing was
found when something was. The row now shows the figure with
`Unsupported` coverage and `snapshot` in place of a change, which is
exactly what it is.

### D38. Cumulative totals take the latest reading per subject

`latest_cumulative` previously filtered on a single global maximum
`collected_at`, so it returned whichever subject happened to be written
last. The reference account has 28 crates and the download total read
121 instead of 6,751.

Each subject is collected at its own instant, so the correct query takes
the newest reading per subject and sums those. A re-snapshotted subject
contributes once, at its newest value.

### D39. Package repository slugs are normalized at write time

`packages.repo_slug` holds `owner/name`, computed when the row is
written.

Joining packages to repositories previously needed string surgery on the
declared URL inside each query, which is both slow and wrong for the
shapes registries emit: `git+` prefixes, `.git` suffixes, SSH form, and
deep links into a subdirectory. Normalizing once keeps the parsing in
one tested place and lets time-to-first-release join directly.
