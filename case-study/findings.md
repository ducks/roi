# Case study: did AI make `ducks` a 10x developer?

All figures were collected with ROI on 2026-12-09 from the live GitHub
and crates.io APIs. The generated reports are alongside this file.
Reproduce with:

```sh
export ROI_GITHUB_TOKEN=$(gh auth token)
roi collect ducks
roi compare ducks --baseline 2025 --comparison 2026
```

Periods are year-to-date aligned: January 1 to December 9 in each year,
so a complete 2025 is never compared against an incomplete 2026.

## The short answer

Public activity rose by roughly 6x. Software distribution rose by far
more. Whether any of that is productivity, and whether AI caused it, this
data cannot say. Two of the largest multipliers turn out to be artifacts
of automation and of a near-empty baseline rather than of engineering.

## What changed

| Metric | 2025 | 2026 | Change |
|---|---:|---:|---:|
| Commits authored | 1,364 | 8,552 | 6.3x |
| Active development days | 131 | 295 | 2.3x |
| Commits per active day | 10.4 | 29.0 | 2.8x |
| Repositories created | 26 | 98 | 3.8x |
| Unique logical releases | 18 | 528 | 29.3x |
| GitHub releases published | 18 | 313 | 17.4x |
| Package versions published | 0 | 193 | new |
| Packages first published | 0 | 23 | new |
| Distribution channels used | 1 | 2 | 2.0x |
| Pre-existing projects maintained | 2 | 22 | 11.0x |
| New projects per maintained project | 13.0 | 4.5 | 0.3x |

The 2024 baseline is almost empty: 33 commits across 10 active days, and
no repositories created. Comparing 2024 to 2025 produces a 51.6x commit
multiplier, which says more about 2024 being an inactive year than about
2025 being a transformed one. This is the clearest case in the data of a
large multiplier carrying almost no information.

## Finding 1: the release numbers are mostly a robot

ROI collected 341 GitHub releases across 157 repositories. Of those,
**333 were published by `github-actions[bot]`**.

Excluding automated activity changes the delivery picture completely:

| Metric | 2025 | 2026 | Change |
|---|---:|---:|---:|
| GitHub releases, all authors | 18 | 313 | 17.4x |
| GitHub releases, humans only | 1 | 7 | 7.0x |

So "17x more releases shipped" is largely the output of a release pipeline
that was configured once and then ran on every tag. Writing that pipeline
was real engineering. Running it 306 times was not 306 units of effort.

This is not a reason to discard the metric. An automated release pipeline
is a genuine capability, and shipping 313 versions is materially different
from shipping 7 by hand. But presenting the unfiltered number as evidence
of a 17x developer would be a straightforward misreading, which is why
ROI records bot authorship on every event and makes the filter a visible
choice rather than a silent default.

## Finding 2: entering a package ecosystem is the strongest signal

The crates.io data is the most defensible evidence of changed output,
because publishing is a dated, deliberate, externally verifiable act.

| | 2025 | 2026 |
|---|---:|---:|
| Crates first published | 5 | 23 |
| Versions published | 3 | 193 |

All 5 crates in 2025 were first published on a single day, December 14,
in the last three weeks of the year. Before that, this developer had never
published to crates.io. In 2026 they published 23 more and shipped 193
versions.

Note what the year-to-date alignment does here. The December 2025
publications fall outside a window ending December 9, so the aligned
comparison shows 2025 as zero. That is correct rather than a bug: in the
equivalent portion of 2025, nothing had been published. The full-calendar
comparison shows the 5. Both are true, and the report labels which window
it used.

This is also the only metric where a 0 baseline is genuinely meaningful.
ROI reports it as "new (+23)" rather than as an infinite multiplier,
because a developer who published nothing and then published 23 packages
has not become infinitely more productive.

## Finding 3: creation outpaced distribution

98 repositories were created in 2026. Twenty of them published a GitHub
release, a rate of roughly 20%.

That 20 is a lower bound. Linking a crate back to a repository relies on
the crate declaring one, and four crates in this account declare none, so
a project that shipped only to crates.io under a crate with no repository
field would not be counted here. Even allowing for that, most new
repositories in 2026 show no evidence of ever distributing anything. Some of those are certainly finished and useful;
a personal tool does not need a registry. But it does mean the
repository-creation multiplier of 3.8x and the distribution figures are
measuring different things, and that creating a repository has become
cheap enough that it is a weak signal of completed work.

## Finding 4: maintenance improved, against expectation

The premise going in was that a developer shipping 3.8x more
repositories would be spreading themselves thinner. The data says the
opposite.

| | 2025 | 2026 |
|---|---:|---:|
| Pre-existing projects receiving meaningful updates | 2 | 22 |
| New projects per maintained project | 13.0 | 4.5 |

"Meaningful" here is at least three non-bot commits from the developer,
in a repository that already existed when the period began. The
threshold exists so a single automated dependency bump cannot qualify a
project as maintained.

In 2025 this developer created 13 repositories for every pre-existing
project they meaningfully updated. In 2026 that fell to 4.5. More was
created, but much more was also maintained, and the ratio of creation to
upkeep improved by roughly a factor of three.

This is the clearest case in the study of a metric contradicting the
expected narrative. It is also the metric that required the most work to
measure: GitHub's period totals say how much happened but not where, so
answering it needed an author-filtered query against each of 157
repositories for each period.

Two caveats. Twenty-two maintained projects out of the 52 non-fork
repositories that predate 2026 still leaves more than half untouched. And no repository in
this account has ever been archived, so nothing has been deliberately
closed out either.

## Finding 5: output tripled, range did not move

The breadth dimension is the one place where a metric came back
genuinely flat, and it is flat in an unusually literal way.

| | 2025 | 2026 |
|---|---:|---:|
| Repositories worked in | 41 | 128 |
| Languages used | 15 | 15 |
| Package ecosystems entered | 1 | 0 |

Not 15 and a similar 15. The same fifteen: CSS, Go, HTML, JavaScript,
Lua, Makefile, Nix, Nushell, Python, Ruby, Rust, SCSS, Shell, Svelte,
TypeScript. Tripling the number of repositories worked in produced no
language that was not already in use.

The result is not an artifact of where the threshold sits. At a 1%
share it is 18 against 19, at 5% and 10% it is identical, and at 25% it
is 13 against 14. At most one language separates the years no matter
where the line is drawn.

The second breadth signal agrees, and it is the stronger one because
publication dates are real timestamps rather than a snapshot of current
bytes. Both package registries this developer uses were entered in
2025, RubyGems on November 13 and crates.io on December 14. Neither was
entered in 2026, because there was nothing left to enter.

For contrast, the method does detect change when there is change: 2024
returns a completely different set of three languages from a
three-repository population.

So the picture is a developer who built far more in 2026 while working
in exactly the same technical range. Whether that reads as focus or as
a ceiling, the data does not say. It is worth noting that the range was
already wide: fifteen languages and two package ecosystems is not a
narrow starting point, and there may simply have been little left to
expand into.

## Finding 6: the measurements disagree

| View | Multiplier |
|---|---:|
| Languages used | 1.0x (unchanged) |
| New projects per maintained project | 0.3x (improved) |
| Active days | 2.3x |
| Commits per active day | 2.8x |
| Repositories created | 3.8x |
| Commits | 6.3x |
| Releases, humans only | 7.0x |
| Pre-existing projects maintained | 11.0x |
| Releases, all authors | 17.4x |
| Package versions | new, from zero |

There is no single number here. Working more days accounts for 2.3x of
the commit increase and committing more per day accounts for the rest,
and those are different claims: one is time spent, the other is output
rate. A reader who wants "10x" can find it in the release column. A
reader who wants "2x" can find it in the active-days column. Both are
reading the same developer.

ROI deliberately produces no aggregate score, because choosing weights
across these columns would be choosing the answer.

## What this data cannot show

- **Whether AI caused any of it.** Nothing here is evidence of
  causation. 2026 is also the year this developer's public activity
  pattern changed in several ways at once.
- **Productivity.** Commit volume responds to commit conventions, squash
  merging and monorepo layout. None of those changed the work done.
- **Hours worked.** Active days counts dates, not effort. A day with one
  commit and a day with eighty both count once.
- **Quality.** No reverted-commit, CI-history or reopened-issue data was
  collected, and crates.io reports no yanked versions in this account.
- **Private work.** `restrictedContributionsCount` was 0 for all three
  years, so for this account the public record is the whole record. That
  will not hold for a developer employed on private repositories.

## Methodological problems found while building this

These are limitations of ROI as it stands, not of the data.

**Daily commit counts are apportioned, not observed.** GitHub provides an
authoritative commit total per period and a daily calendar of *all*
contribution types. For 2026 the calendar sums to 9,448 against 8,552
commits, and the 896 surplus decomposes exactly into 411 pull requests,
358 issues and 32 reviews. ROI distributes the authoritative total across
active days in proportion to calendar activity, so every period total is
exact while per-day figures are estimates. Each event's evidence says so.
Getting true dated commit counts would require per-repository commit
history across 157 repositories and three years.

**Per-repository attribution costs one query per repository per
period.** For this account that is 157 repositories across three
periods, which takes around two minutes and consumes a meaningful share
of an hourly GraphQL budget. A public service analysing many accounts
would need to budget for this rather than treat it as free.

**The per-repository breakdown is truncated.** GitHub caps
`commitContributionsByRepository` at 100 repositories, and for 2026 this
account saturates it. Repository-level figures are a lower bound, and the
report labels the source as partial for that reason.

**npm is unresolved, not zero.** An npm account named `ducks` exists with
one package from 2016, but npm exposes no verifiable link between that
account and the GitHub account. ROI refuses to attribute it and reports
"unresolved attribution". That is the correct outcome, and it is
different from the observed zero it would show if the account were
confirmed and empty.

**PyPI is unsupported.** There is no JSON API from a maintainer to their
projects, so discovery requires scanning repository manifests. Not yet
implemented, and reported as unsupported rather than as zero.

**Language breadth is weak as historical evidence.** Language counts
come from byte shares as GitHub reports them today, so they cannot say
when any of that code was written. The threshold is applied per
repository rather than across total bytes, because a global share lets
one large project dominate: Rust is 64% of this account's bytes, which
would push Nix under 1% despite its appearing in 78 repositories.

The metric is still only a snapshot. It is reported because it is the
best available signal and because, in this case, it agrees with the
dated ecosystem data. Ecosystem entry remains the stronger evidence.

**Downloads cannot be a period metric.** Lifetime downloads across all 28
crates stood at 6,750 when collected. crates.io exposes no historical
series, so this number describes December 9 2026 and cannot be attributed
to either year. ROI stores it as a dated snapshot and marks period
comparison unsupported until it has accumulated its own history.

## Surprising results

1. **The 98% automation rate on releases.** Going in, "releases" looked
   like a clean delivery signal. It turned out to be mostly a measure of
   whether someone has set up a tag-triggered workflow.

2. **Adoption did not follow output.** 6,750 lifetime downloads across 28
   crates is modest, and the most-downloaded crate has 1,371. A 29x
   increase in releases did not produce a comparable increase in people
   using the software. Shipping more is not the same as reaching more
   people, and the two are measured separately for exactly this reason.

3. **Maintenance improved while creation accelerated.** The expected
   trade-off did not appear. See finding 4.

4. **No repositories archived.** 157 repositories, 98 of them created
   this year, none archived. Nothing has been deliberately closed out.

5. **The 2024 baseline is too thin to use.** It was intended as a
   historical control. With 33 commits it functions mainly as a
   demonstration that percentage growth from a near-zero base is
   meaningless.

## This is one developer

Everything above describes a single account: the one belonging to the
person who built the measuring tool. That is the weakest possible sample,
and two specific biases follow from it.

The tool was built while looking at this data, so its metrics were chosen
partly because this account has them. An account with no published
packages would get far less out of ROI than this one does.

The aggregate research machinery exists and is tested, but with one
analyzed account the research page correctly publishes nothing and says
the study is still collecting. A median over one person is not a
statistic. The population floor is five accounts for an aggregate figure
and ten for a cohort comparison.

Whatever the aggregate eventually shows, it will describe people who
visited a website about AI and developer productivity. That is not a
random sample of developers, and it never will be.

## What would strengthen this

- True dated commit counts, which would require walking per-repository
  commit history rather than apportioning a period total.
- PyPI and npm discovery via repository manifest scanning.
- Dated star and fork events, which GitHub does expose, for a real
  adoption trend rather than a current total.
- CI run history for the quality dimension, accepting that retention
  limits mean older periods will be genuinely unavailable.
- Snapshot accumulation over time so downloads eventually become a real
  period metric.
- Other developers. One self-selected developer who built the measuring
  tool is not a sample.

## Conclusion

Observable public engineering activity for this developer rose
substantially between 2025 and 2026, by about 6x in commits and more in
distribution. The strongest single piece of evidence is entering a
package ecosystem and publishing 193 versions where previously there were
none.

But the largest multiplier in the report is mostly a robot, the second
largest comes from a zero baseline, and most new repositories never
shipped anything. Downloads did not scale with releases.

Two findings went against expectation. Maintenance improved: the ratio
of projects created to pre-existing projects maintained fell threefold,
so whatever changed in 2026, it was not simply abandoning more work
faster. And breadth did not move at all: the same fifteen languages in
both years, across three times as many repositories, with both package
ecosystems entered in 2025 and none in 2026.

More was built, in the same range, with better upkeep.

Whether this developer became faster, more capable, more prolific, or
simply busier is not settled by this data, and the honest summary is
that the measurements disagree with each other.

The question in the project's title remains open. What the data does
establish is that "10x" is not a number you can read off a dashboard
without first deciding which column you wanted it to come from.
