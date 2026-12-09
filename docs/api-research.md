# Data source API research

Every claim here was verified empirically against the live APIs on
2026-12-09, not taken from documentation. Commands are reproducible.

## GitHub

Authentication: a token is effectively mandatory. Unauthenticated REST is
60 requests/hour; authenticated is 5,000/hour. GraphQL is 5,000 points/hour
and is billed by node count, not request count.

### What has complete historical coverage

`user.contributionsCollection(from:, to:)` in GraphQL returns per-period
totals for commits, pull requests, reviews, issues and repository creation.
It accepts an arbitrary window of up to one year, so a multi-year comparison
needs one query per period. Verified for `ducks`:

| Period (Jan 1 - Dec 9) | Commits | PRs | Reviews | Issues | Repos created |
|---|---|---|---|---|---|
| 2024 | 33 | 2 | 0 | 0 | 1 |
| 2025 | 1,448 | 24 | 2 | 11 | 29 |
| 2026 | 8,545 | 411 | 32 | 358 | 101 |

Caveats that matter:

- `totalCommitContributions` counts only commits to the default branch of
  non-fork repositories, and only those GitHub attributes to the account.
  Commits authored under an unlinked email address are invisible.
- `restrictedContributionsCount` is the count of private contributions. It
  is 0 here, but it must be surfaced as a coverage figure rather than
  silently folded into a total.
- `commitContributionsByRepository` caps at 100 repositories. For `ducks`
  in 2026 the list is saturated at exactly 100, so the per-repository
  breakdown is known to be truncated and must be labelled as such.

### What does NOT have complete coverage

These three limits shape the whole collection design.

- **Search API.** `search/commits?q=author:ducks author-date:2026-01-01..2026-12-09`
  reports `total_count: 10057` with `incomplete_results: true`, and
  pagination stops at 1,000 results. The total is also inconsistent with
  `contributionsCollection` (8,545) because it counts all branches and
  forks. Unusable as a primary metric.
- **Events API.** `users/ducks/events` returned 100 events spanning
  2026-11-26 to 2026-12-08, roughly 12 days. GitHub caps this at 300
  events / 90 days. Useless for year-over-year work.
- **Repository language breakdown.** `languages` returns current bytes per
  language, not historical usage. For `ducks/replaybook` it reports Python
  as primary with Rust close behind. This is evidence of the repository's
  state today and cannot be attributed to any past reporting period.

### The sound commit path

Per-repository, author-filtered, time-bounded history:

```graphql
repository(owner:"ducks", name:"replaybook") {
  defaultBranchRef { target { ... on Commit {
    mine: history(since:"...", until:"...", author:{id:"MDQ6VXNlcjg2ODk1OQ=="}) { totalCount }
    all:  history(since:"...", until:"...") { totalCount }
  }}}
}
```

Both fields returned 683 for this repository, meaning the owner authored
all of them. The two numbers must stay separate: a repository receiving
500 commits is not its owner authoring 500 commits. The author filter
takes a GraphQL node id, obtained once from `user(login:) { id }`.

Scale for this account: 160 repositories total, 150 owned non-forks,
7 forks.

### Release attribution

`releases` exposes `tagName`, `publishedAt`, `isPrerelease` and `author`.
For `ducks/replaybook`, all three most recent releases of 43 total were
authored by `github-actions[bot]`. Automated releases are the norm in this
account, so "releases published" is a measure of a configured pipeline, not
of human effort. Bot authorship must be recorded on the event, and
filtering it must be a user-visible choice.

## crates.io

No authentication needed. Requires a descriptive User-Agent; requests
without one are rejected. Documented courtesy limit is roughly 1 request
per second.

- `GET /api/v1/users/{login}` returns a numeric id and, critically,
  `github_username_matches: true` plus the GitHub avatar URL containing the
  GitHub numeric user id (868959 for `ducks`). This is verified identity
  evidence, not a username coincidence.
- `GET /api/v1/crates?user_id={id}` lists owned crates. 28 for this user,
  with `created_at` and a `repository` field.
- `GET /api/v1/crates/{name}` returns every version with `created_at`,
  `yanked`, `downloads` and `published_by.login`. This gives true
  per-version publication attribution, the strongest evidence any registry
  in scope provides.

Two real edge cases already present in this data:

- Four crates (`claux`, `gitvote`, `on-call`, `replaybook`) have a null
  `repository` field, so they cannot be linked to a repository by metadata
  alone.
- `whoami-cli` declares `repository: github.com/jakegoldsborough/whoami-spec`,
  a different GitHub account belonging to the same person. Repository-URL
  matching alone would fail to attribute it; it needs an explicit mapping.

Downloads are lifetime totals per version. crates.io does not expose
historical per-period download counts, so download figures can never be
presented as year-specific activity. Snapshotting over time is the only
way to build that history.

## npm

No authentication needed for reads.

- `GET /-/v1/search?text=maintainer:{login}` finds packages by maintainer.
  For `ducks` this returns exactly 1 package, `practice-npm-package`,
  published 2016-10-14. That is a genuine zero for both reporting periods
  and must be reported as observed zero, not as missing data.
- `GET /{package}` (the packument) contains a `time` map of every version
  to its publication timestamp, plus `maintainers`. Verified on `express`:
  322 time entries back to 2010.

The packument gives publication dates but not which maintainer published
each version, so npm attribution is weaker than crates.io. Download stats
come from a separate endpoint and do support date ranges, unlike crates.io.

## PyPI

No authentication needed.

- There is no JSON API mapping a maintainer to their projects. The user
  page at `pypi.org/user/{login}/` returns HTML only. Scraping it is
  fragile and discouraged.
- `GET /pypi/{project}/json` returns `releases` keyed by version, each file
  carrying `upload_time_iso_8601`. Verified on `requests`: 163 releases.
  Note some versions have an empty file list, so a version can exist with
  no retrievable upload date.
- `info.project_urls` and `info.home_page` carry the source repository link,
  which is the usable direction of association.

Consequence: PyPI discovery must run repository-manifest-first. Find
`pyproject.toml` or `setup.py` in the developer's repositories, extract the
distribution name, then confirm via the project JSON that the package
points back at that repository. Verified that per-file manifest probing
works: `repos/ducks/replaybook/contents/Cargo.toml` resolves, while
`package.json` and `pyproject.toml` return 404.

## Design consequences

1. `contributionsCollection` for period totals; per-repository
   author-filtered history for anything needing repository attribution.
   Never the Search or Events APIs for historical metrics.
2. Registry discovery is bidirectional: registry-to-repository via owner
   listings where they exist (crates.io, npm), and
   repository-to-registry via manifests where they do not (PyPI).
3. Download counts are lifetime-to-date on crates.io. Store them as
   dated snapshots and never label them as period activity.
4. Bot authorship is a first-class field on release events.
5. Every metric needs a coverage state distinct from zero, because this
   account genuinely has observed zeros (npm) alongside genuinely
   unavailable data (historical languages, pre-snapshot downloads).
