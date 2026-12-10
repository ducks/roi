# Methodology

How ROI defines what it measures, and what those measurements cannot
mean. Per-metric definitions live in the metric catalog and are printed
by `roi metrics explain <id>`, so this document covers the reasoning that
spans metrics.

## The research question

Did observable public software engineering activity change during a
period of widespread AI adoption?

That is the question ROI can address. These are not:

- Did productivity change?
- Did AI cause the change?
- Did software quality change?
- How many hours did someone work?

Public activity is a proxy with known distortions. ROI's job is to
measure the proxy accurately and be explicit about the gap.

## Reporting periods

A period is a half-open UTC interval `[start, end)`. Half-open removes
the double-counting an inclusive end date causes at a boundary: an event
at exactly `2026-01-01T00:00:00Z` belongs to 2026 and to no other period.

**Equivalent periods by default.** When the comparison year is still
running, both periods are truncated to the same elapsed portion. A
complete 2025 is never compared against a partial 2026 unless explicitly
requested, and if it is, the report carries a visible warning.

**Alignment anchors on calendar date, not day number.** Year-to-date
truncation uses the same month and day in each year. Day-of-year
arithmetic would misalign across a leap year, since day 100 of 2024 and
day 100 of 2025 are different dates. A February 29 anchor falls back to
March 1 in a non-leap year.

The residual one-day difference between a leap-year and non-leap-year
window is absorbed by a one-day tolerance, which classifies the pair as
year-to-date rather than mismatched. It is a rounding artifact, not a
methodological problem.

**Rate normalization.** Where periods differ in length, each metric also
reports a per-day normalized ratio so an unequal window cannot masquerade
as a change in output.

## Coverage: absence of evidence is not evidence of absence

Every metric value carries a coverage state:

| State | Meaning |
|---|---|
| Observed zero | The source was queried successfully and the activity did not occur. A real measurement. |
| Complete | Queried successfully, data returned. |
| Partial | Data returned but known to be truncated. The note says how. |
| Unavailable | The source could not be queried. |
| Unsupported | The source does not expose this metric for anyone. |
| Unresolved attribution | Data exists but could not be confidently attributed. |

This distinction is load-bearing rather than decorative. The first case
study produced all six states at once: a genuine zero on npm, genuinely
unavailable historical download data, a known-truncated GitHub repository
breakdown, and an unsupported PyPI. Collapsing them to `0` or `null`
would misreport most of them.

Only observed zero, complete and partial permit arithmetic. A count
derived from a failed collection is discarded rather than reported,
because it is not a measurement.

Coverage merges pessimistically within a source, so a metric is never
presented as more complete than its weakest input. Across registries it
merges differently: a metric stays usable when at least one registry
succeeded, and the coverage note names the registries that did not
contribute. Otherwise an unqueryable PyPI would erase real crates.io
data.

## Zero denominators

Growth from a zero baseline has no multiplier, and there is no code path
that divides by one. The ratio type has four cases:

```text
2025: 0 packages published
2026: 12 packages published

Absolute change: +12
Rendered as:    "new (+12)"
Multiplier:     none exists
Percentage:     none exists
```

Both periods zero renders as "no activity", which is distinct from a 0%
change. Either period lacking comparable data renders as "n/a".

This matters because the headline question invites the error directly. A
developer with no packages in 2025 and twelve in 2026 has not become
infinitely more productive.

## Attribution

**Owner commits are not repository commits.** A repository receiving 500
commits does not mean its owner authored 500. ROI collects both, with an
author-filtered query for the former, and never substitutes one for the
other.

**Bots are labelled, not hidden.** Automation authorship is recorded on
every event from the platform's own type where available. Excluding bots
is a user-visible choice because both views are legitimate. In the first
case study, 333 of 341 GitHub releases were published by
`github-actions[bot]`, and excluding them dropped the 2026 release count
from 313 to 7. Writing that pipeline was engineering; running it 306
times was not 306 units of effort.

**Private contributions are disclosed, not absorbed.** GitHub reports a
count of private contributions without itemizing them. ROI surfaces the
count as coverage and excludes it from totals.

## Identity resolution

A GitHub username is not a crates.io username, an npm account or a PyPI
maintainer. ROI never associates accounts on a name match alone.

Confidence levels, in ascending order:

| Level | Basis | Counts by default |
|---|---|---|
| Unresolved | No association found | no |
| Ambiguous | Multiple candidates, or a name match only | no |
| Inferred | Circumstantial, such as a declared repository URL | no |
| Strongly supported | Independent signals agree | yes |
| Verified | The platform asserts a checkable link, or the user confirms | yes |

Two or more independent inferred signals are promoted to strongly
supported. A package that both declares the developer's repository and is
declared by that repository's manifest is corroborated from both
directions. A single signal is never promoted.

**Verified requires a checkable identifier.** crates.io reports
`github_username_matches` and serves an avatar URL containing the GitHub
numeric user id. The link is verified only when that id matches the id
already collected from GitHub. Two sources agreeing on a stable
identifier is evidence; two sources agreeing on a string is not.

npm and PyPI assert nothing verifiable, so their accounts reach at most
ambiguous without an explicit user mapping, and do not feed headline
numbers. That is the intended outcome.

**Overrides are first-class** because inference will be wrong. In the
reference account one crate declares a repository under a second GitHub
account belonging to the same person, which no amount of metadata
matching can resolve.

**Relationship types are kept distinct.** Published by the developer,
owned but published by CI, owned, associated with a repository, published
by a third party, and unrelated are different claims. Only the first
three count toward delivery. A package merely declaring your repository
is not evidence you shipped it.

## Release association

A project may publish one version to GitHub Releases, crates.io and a
container registry. That is **one logical release through three
channels**, not three shipped projects. Both numbers are preserved:
unique logical releases, and distribution events.

Grouping is by resolved project and normalized version, where
normalization strips a leading `v` and any build metadata after `+`, so a
`v1.2.0` tag matches a `1.2.0` registry version.

Deduplication is deliberately conservative. Independent packages in a
monorepo have separate release lifecycles and are never merged on a
shared repository. Where identity resolution supplied no project, the
package or repository name is used as the key, so unresolved identity
cannot collapse unrelated packages together.

A release counts as automated only when every channel's publication was
automated. A human publishing to one channel makes the release
human-driven.

## Documented thresholds

Judgment calls are configuration, not magic numbers.

**Maintenance** requires at least three non-bot commits from the
developer in the period, so a single automated dependency bump cannot
qualify a project as actively maintained.

**Language use** requires a minimum share of repository bytes, so a
generated configuration file is not read as adopting a language.

Both are set in `roi.toml` and reported with the metric.

## Known weak metrics

Some metrics are the best available signal while still being poor
evidence. They are kept and labelled rather than dropped.

**Language breadth.** The byte-share threshold is applied within each
repository, not across a developer's total bytes. A global share lets
one large project dominate, so a language used in dozens of small
repositories falls below the floor while contributing real breadth.

GitHub reports current bytes per language, not historical usage. A repository rewritten from Python to Rust reports both
today regardless of which year the Rust appeared. Ecosystem entry,
derived from dated first publications, is the stronger breadth signal
because publishing is a dated, deliberate act.

**Daily commit counts are apportioned.** GitHub provides an
authoritative commit total per period and a daily calendar of *all*
contribution types. Verified on live data: the 2026 year-to-date calendar
sums to 9,448 against 8,552 commits, and the surplus decomposes exactly
into 411 pull requests, 358 issues and 32 reviews. ROI distributes the
authoritative total across active days in proportion to calendar
activity. Every period total is exact; per-day figures are estimates, and
each event's evidence says so.

**Downloads are snapshots.** crates.io exposes lifetime totals with no
historical series. Period comparison is reported as unsupported until ROI
has accumulated its own dated snapshot history. Presenting a lifetime
total in a 2026 column would read as 2026 activity while including every
download since publication.

**Issue resolution time covers only closed issues**, so a backlog of old
open issues is invisible in it. Self-filed issues closed immediately pull
the median down.

## Direction

Each metric declares whether an increase is plausibly better, plausibly
worse, or neither. Reports never colour every increase green. More
reverted commits, more reopened issues and a growing backlog are not
improvements, and growth in a count like languages used carries no
evaluative meaning at all.

Even for metrics where more is plausibly better, the direction is a
display hint and not a verdict. More commits is not more productivity.

## Confounders

A year-over-year change in public activity may reflect any of:
employment changes, working hours, a shift between public and private
work, pre-existing growth trends, changed responsibilities, repository
transfers, automated release pipelines, bot activity, monorepo adoption,
squash merging, changed commit conventions, or changed distribution
practices.

ROI cannot see any of these. They are listed in every report.

## AI usage

Self-reported only, and labelled as such wherever shown.

ROI never infers AI usage from activity levels, commit messages, coding
style or any other speculative detection method. An increase in output
is not evidence that someone used AI.

Derived figures such as inference cost per release are presented as
ratios of self-reported spending to observed output, never as financial
return, unless a monetary return has actually been established.

## No aggregate score

There is no field anywhere that combines dimensions into one number.

The seven dimensions are independent and may disagree. In the first case
study they disagreed substantially: 2.3x on active days, 6.3x on commits,
7.0x on human-authored releases, 17.4x on all releases. Choosing weights
across those columns would be choosing the answer, and it would hide
exactly the tension the project exists to surface.

## Reproducibility

Every report records its methodology version, event schema version,
generation timestamp, source coverage and the command that reproduces it.
Any change to how a metric is derived bumps the methodology version,
because it invalidates comparison against older snapshots.
