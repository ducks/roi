# Data source capabilities

Generated from each adapter's self-description. Run
`roi sources list --detail` for the live version.

Every claim here was verified against the live APIs rather than taken
from documentation. The verification commands and raw findings are in
`api-research.md`.

## Summary

| Source | Auth | History | Per-version publisher | Status |
|---|---|---|---|---|
| GitHub | required | complete | n/a | implemented |
| crates.io | none | complete | yes | implemented |
| npm | none | complete | no | discovery implemented, attribution needs a mapping |
| PyPI | none | complete | no | needs manifest discovery |
| RubyGems | none | complete | no | implemented |

## GitHub

Authentication is effectively mandatory: 60 requests per hour
unauthenticated against 5,000 authenticated.

**Used:** `contributionsCollection` for period totals, author-filtered
`history` for per-repository commit attribution, `releases` for
distribution, `repositories` for metadata and languages.

**Not used for counts, with reasons:**

- *Search API.* Reports a higher commit count for the same window because
  it counts all branches and forks, flags its own totals as incomplete,
  and paginates only to 1,000 results. For `ducks` in 2026 it reported
  10,057 against the authoritative 8,552.

  It *is* used to discover which repositories the developer opened pull
  requests against, because that is a set of names rather than a count
  and the cap only makes the set a lower bound. Without it, external
  contributions made by pull request are invisible: for the reference
  account the commit breakdown found 3 external repositories and pull
  request search found 11 more.
- *Events API.* Returned 12 days of history in testing against a
  documented cap of 300 events or 90 days. Cannot support year-over-year
  comparison.

**Known limits:**

- `commitContributionsByRepository` is hard-capped at 100 repositories.
  An account active in more saturates it, and repository-level figures
  become a lower bound.
- Commits authored under an email address not linked to the account are
  invisible.
- Only default-branch commits in non-fork repositories are counted.
- The contribution calendar counts all contribution types, not just
  commits, so daily commit figures are apportioned from the
  authoritative period total.
- Language bytes describe the repository at collection time and are not
  historical evidence.
- Releases are frequently authored by `github-actions[bot]`.

## crates.io

No authentication. A descriptive User-Agent is mandatory; requests
without one are rejected. Roughly one request per second is the stated
courtesy limit.

**Strongest registry adapter in scope.** It is the only one that records
who published each individual version, and the only one asserting a forge
link with a checkable numeric identifier.

**Endpoints used:**

- `GET /api/v1/users/{login}` — numeric id, `github_username_matches`,
  and an avatar URL carrying the GitHub numeric user id
- `GET /api/v1/crates?user_id={id}` — owned crates
- `GET /api/v1/crates/{name}` — every version with `created_at`,
  `yanked`, `downloads` and `published_by`

**Known limits:**

- Downloads are lifetime totals per version with no historical series.
  They describe collection time and cannot be attributed to a period.
- The `yanked` flag reflects status at collection time, not publication.
- Some crates declare no repository, reachable only through registry
  ownership.

## npm

No authentication for reads.

**Endpoints used:**

- `GET /-/v1/search?text=maintainer:{login}` — packages by maintainer
- `GET /{package}` — the packument, whose `time` map covers every
  published version
- `GET https://api.npmjs.org/downloads/point/{from}:{to}/{package}` —
  ranged downloads

**Known limits:**

- The packument gives publication dates but **not** which maintainer
  published each version, so attribution is weaker than crates.io.
- npm asserts nothing verifiable linking an account to a forge identity,
  so an npm account reaches at most ambiguous confidence without an
  explicit user mapping.
- Maintainer search reflects current maintainers, not maintainers at the
  time of a past publication.
- Unpublished versions disappear entirely and leave no trace.
- The `time` map contains synthetic `created` and `modified` keys that
  are not versions.
- `repository` is either a string or an object.

**Better than crates.io in one respect:** downloads support explicit date
ranges, so npm download figures can be a genuine period metric.

## PyPI

No authentication.

**The critical limit:** there is no JSON API mapping a maintainer to
their projects. The user page is HTML only, and scraping it was rejected
as fragile and discouraged by the platform.

So discovery must run repository-manifest-first: find `pyproject.toml` or
`setup.py` in the developer's repositories, extract the distribution
name, then confirm via the project JSON that the package points back at
that repository. This is implemented in the adapter but not yet wired
into collection, so PyPI currently reports as unsupported rather than as
zero.

**Endpoints used:**

- `GET /pypi/{project}/json` — `releases` keyed by version, each file
  carrying `upload_time_iso_8601`, plus `project_urls` and `home_page`

**Known limits:**

- A release can appear with an empty file list and therefore no
  retrievable upload date. Such versions are skipped rather than dated by
  guesswork.
- Release files carry no publisher identity.
- The `author` field is free text and is not a reliable identifier.
- `project_urls` values may be null.

## RubyGems

No authentication. Sits between crates.io and npm in attribution
strength: it has an owner listing like crates.io, but no per-version
publisher, so attribution rests on ownership like npm.

**Endpoints used:**

- `GET /api/v1/owners/{login}/gems.json` — gems owned by an account.
  Returns `[]` with HTTP 200 for an account with no gems, which is an
  observed zero rather than an error.
- `GET /api/v1/gems/{name}.json` — `source_code_uri` and `homepage_uri`
- `GET /api/v1/versions/{name}.json` — every version with `created_at`,
  `downloads_count` and a native `prerelease` flag. Verified on `rails`:
  523 versions.

**Better than the others in one respect:** prerelease status is stated
directly rather than inferred from the version string, so an
unconventional versioning scheme cannot be misread. ROI prefers a
registry's own statement over its heuristic wherever one is offered.

**Known limits:**

- No per-version publisher, so attribution is as weak as npm.
- A yanked version disappears from the versions listing entirely, so
  yanks cannot be counted at all.
- Downloads are lifetime totals with no historical series.
- `homepage_uri` is often a documentation site, so `source_code_uri` is
  preferred and a homepage is accepted only when it parses as a
  repository.

## Planned

The adapter interface accommodates these without changes to the event
model. None are implemented.

GitLab, Codeberg, self-hosted Forgejo and Gitea, local Git repositories,
The Go module proxy, Maven Central, NuGet, Docker Hub, GitHub
Container Registry, Packagist, Hex, Nixpkgs, CI/CD platforms,
user-supplied activity exports, and AI inference usage exports from
OpenRouter, OpenAI, Anthropic and local agent harnesses.

Each needs its own research pass. Do not assume a registry exposes
historical ownership, downloads or publication events.
