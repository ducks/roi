# ROI

**Return on Inference**

**Did AI make you a 10x developer?**

Compare your software engineering activity before and during the rise of
AI-assisted development.

ROI is a research platform, not a vanity statistics generator. It collects
observable public engineering activity across the software development
lifecycle, compares equivalent reporting periods, and reports multiple
independent dimensions that are allowed to disagree with one another.

It does not produce a productivity score, and it will not tell you that
AI caused anything.

## Why

2026 was the first full calendar year in which many developers could
incorporate capable AI coding agents into everyday work. There has been a
lot of discussion about whether this made individual engineers
dramatically more productive, and comparatively little observable
evidence either way.

ROI looks for that evidence across the whole lifecycle rather than in
commit counts alone: did people write more code, ship more software,
enter new ecosystems, maintain more projects, accumulate more debt, and
did anyone actually use the result.

The project does not assume the answer is positive. An early finding from
the first case study is that the single largest multiplier in the report
turned out to be a release pipeline rather than a person.

## Quickstart

Requires Rust 1.90 or later and a GitHub token. GitHub allows only 60
unauthenticated requests per hour, which is not enough to collect a year
of activity.

```sh
export ROI_GITHUB_TOKEN=$(gh auth token)

make build

./target/release/roi collect ducks
./target/release/roi compare ducks --baseline 2025 --comparison 2026
```

A full report with methodology, provenance and limitations:

```sh
./target/release/roi report ducks --format markdown -o report.md
```

Machine-readable exports:

```sh
./target/release/roi report ducks --format json -o report.json
./target/release/roi report ducks --format csv  -o report.csv
```

Inspect what the tool knows and does not know:

```sh
./target/release/roi sources list --detail
./target/release/roi sources status ducks
./target/release/roi metrics list
./target/release/roi metrics explain commits_authored
./target/release/roi identity inspect ducks
```

## What it collects

**GitHub**, via GraphQL. Commits, pull requests, reviews, issues,
repositories, releases and language breakdowns.

**crates.io.** Owned crates, full version history with per-version
publisher, and lifetime download totals.

**npm.** Maintainer search and per-version publication dates.

**PyPI.** Per-project release history. Discovery requires repository
manifest scanning, which is not yet implemented.

Every adapter declares its own capabilities, rate limits, historical
coverage and known attribution limits. Run `roi sources list --detail`.

## Design commitments

These are the decisions that distinguish ROI from a statistics dashboard.
Each is enforced in the type system or by a test, not by convention.

**Missing data is not zero.** A `Coverage` value accompanies every metric
and distinguishes observed zero, complete, partial, unavailable,
unsupported and unresolved attribution. A failed npm fetch and a
developer with no npm packages both produce the number 0, and reporting
them identically would be a lie.

**Growth from zero has no multiplier.** There is no code path that
divides by a zero baseline. Zero to twelve packages renders as
"new (+12)", never as a percentage or an infinity.

**Your commits are not your repository's commits.** Owner-authored
commits and total repository commits are collected separately and never
substituted for one another.

**Bots are labelled, not hidden.** In the first case study, 333 of 341
GitHub releases were published by `github-actions[bot]`. Excluding
automation is a visible choice, because both views are legitimate: the
pipeline is real engineering, it just is not repeated effort.

**An inference never becomes a fact.** Identity associations carry
evidence and a confidence level. A matching username is not evidence. A
crates.io link is verified only when the GitHub numeric user id it serves
corroborates the id collected from GitHub.

**Lifetime totals are not period activity.** crates.io exposes no
historical download series, so downloads are stored as dated snapshots
and period comparison is reported as unsupported.

**No aggregate score.** The seven dimensions are reported separately.
Choosing weights across them would be choosing the answer.

## What this cannot show

Public engineering activity cannot establish productivity, hours worked,
private output, AI adoption, AI causality, business value, software
quality, or an individual's share of team output.

A year-over-year change is not evidence of causation. ROI measures
whether observable activity changed during a period of widespread AI
adoption, not whether AI caused any of it.

ROI never infers AI usage from activity levels, commit messages or coding
style. Any AI usage or spending figures are self-reported and labelled as
such.

See `docs/methodology.md`.

## Documentation

- `docs/api-research.md` — what each API actually provides, verified
  empirically rather than taken from documentation.
- `docs/methodology.md` — how each metric is defined and what it cannot
  mean.
- `docs/architecture.md` — crate layout and the collection pipeline.
- `docs/decisions.md` — decision log with the reasoning and the rejected
  alternative.
- `case-study/findings.md` — the first real case study, including the
  methodological problems it exposed.

## Architecture

```text
Data sources -> Raw observations -> Identity resolution
             -> Normalized events -> Deduplication and attribution
             -> Metric calculation -> Period comparison -> Report
```

Collection, normalization, identity resolution and metric calculation all
live in libraries independent of the web application. The CLI and the web
app consume the same crates, so a web report can be reproduced from the
command line.

```text
crates/
  roi-core/      events, periods, coverage, confidence
  roi-storage/   SQLite persistence and migrations
  roi-sources/   source adapters
  roi-identity/  evidence-based identity resolution
  roi-metrics/   metric catalog and period comparison
  roi-analysis/  release association and report assembly
  roi-report/    Markdown, JSON and CSV rendering
  roi-cli/       command line interface
```

## Configuration

Copy `roi.example.toml` to `roi.toml`. Nothing about any particular
account or year is compiled in.

Environment variables:

| Variable | Required | Purpose |
|---|---|---|
| `ROI_GITHUB_TOKEN` | yes | GitHub API token. `GITHUB_TOKEN` and `GH_TOKEN` also work. |
| `RUST_LOG` | no | Log filter, for example `roi=debug`. |

A token is read only from the environment, never from a command-line
argument, because arguments appear in the process list and shell history.

## Container

```sh
make docker

# Collect into an anonymous volume.
docker run --rm -e ROI_GITHUB_TOKEN="$(gh auth token)" \
  -v roi-data:/home/roi/data \
  roi:latest collect ducks --database /home/roi/data/roi.db

docker run --rm -v roi-data:/home/roi/data \
  roi:latest report ducks --database /home/roi/data/roi.db --format markdown
```

The image runs unprivileged as the `roi` user. A bind mount from the host
keeps the host's ownership, so add `--user $(id -u):$(id -g)` if you
mount a host directory instead of a named volume.

## Development

```sh
make test     # all tests
make lint     # fmt check, clippy with warnings denied, tests
make fmt      # format
make check    # fast type check
```

Tests never touch live third-party APIs. Wire-format tests parse
responses captured verbatim from the real APIs, including the cases that
break naive handling: null repository fields, PyPI releases with empty
file lists, npm synthetic time-map keys, and GraphQL errors arriving with
HTTP 200.

## Status

The MVP collects GitHub and crates.io, resolves identities with evidence,
deduplicates logical releases across channels, and generates CLI reports
in four formats.

Not yet implemented: the web application, repository-level maintenance
metrics, PyPI and npm manifest discovery, and the quality dimension. The
metric catalog declares these with `implemented: false` so they appear in
reports as unsupported rather than silently missing.

## License

MIT.
