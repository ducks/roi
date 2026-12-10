# Privacy and data governance

Public availability does not remove the need for responsible handling.
Anyone can submit any GitHub username, so most analyzed accounts belong
to people who never asked to be measured.

## What is collected

Publicly accessible software development metadata only:

- Repository names, creation dates, fork and archive status, star and
  fork counts, and current language byte breakdowns.
- Counts of commits, pull requests, reviews and issues per period, from
  GitHub's own aggregate endpoints.
- Per-repository commit counts attributed to the developer.
- Release tags, publication dates and release authors.
- Package names, publication dates, versions, yank status and lifetime
  download totals.

## What is not collected

- Private repositories or their names. Collection runs with an
  authenticated token that can see them, so they are filtered at the
  point of collection rather than at display. A name that is never
  stored cannot leak through an export, a log, or a backup. The storage
  layer refuses a private record outright as a second line of defence.
  Their existence is disclosed as a report limitation, counted but never
  named.
- Repository contents, diffs or commit messages.
- Email addresses.
- Anything requiring authentication as the analyzed developer.

No code from an analyzed repository is ever executed. Repository and
package metadata is treated as untrusted input, and any URL derived from
it is validated before use.

## Three populations, never conflated

| State | Meaning | How it is reached |
|---|---|---|
| Publicly analyzed | Analyzed from public data | Anyone submits the username |
| Verified owner | Ownership proven | Owner authenticates |
| Research participant | Agreed to contribute context | Verified owner opts in separately |

A report for a publicly analyzed account states plainly that the
analysis uses public data only and does not indicate the developer
requested it, participates in the research, or uses AI tools.

Provenance is written once. A later anonymous search cannot downgrade an
owner-submitted record, and cannot upgrade a visitor-submitted one.

## Consent is granular

Four separate permissions, stored separately and independently
withdrawable:

1. Public observations may contribute to aggregate statistics.
2. The report may appear in a public directory.
3. Self-reported context may be stored.
4. Self-reported context may be shown publicly.

Agreeing to the first does not imply any of the others. Questionnaire
responses are not published by default, and inference spending is never
shown publicly without explicit permission. Consent changes are recorded
in an append-only audit trail.

## Removal

A removal request takes effect immediately and comprehensively:

| Scope | Effect |
|---|---|
| In-flight collection | Cancelled |
| Future searches | Refused, for every visitor |
| Individual reports | No longer served |
| Future aggregates | Account excluded |
| Published snapshots | Withdrawn on request |

A published research snapshot is a fixed historical figure, so
withdrawal removes it rather than silently recalculating it. That is
deliberate: a citable number must not change under a reader's feet, and a
number that must disappear should disappear rather than quietly shift.

Honouring a removal requires keeping a minimal suppression record,
holding the platform and identifier and nothing else. Without it the next
anonymous search would simply re-add the account.

## The account directory

`/directory` lists every analyzed account. Each row names the account,
when it was last analyzed, and whether its owner has verified ownership
or opted into the research. Most rows say "public-data analysis", which
is what being searched for means.

Three deliberate constraints:

**No metrics are shown.** A browsable column of multipliers beside names
sorts into a ranking, and ranking developers is a stated non-goal. The
directory answers whether an account has been analyzed; the report
answers by how much.

**It is excluded from search engines.** `robots.txt` disallows
`/directory`, so the page is reachable by following a link but does not
surface when someone searches a developer's name. Individual reports stay
indexable, since a developer may want to share one.

**Removal takes effect immediately.** An excluded account disappears from
the listing and from the count on the next request.

Being listed does not indicate that a developer requested the analysis,
participates in the research, endorses it, or uses AI tools. The page
states this above the table rather than in a footnote.

## Aggregate exports

Only aggregate results are exported. Individual-level rows are not,
because a row carrying one developer's baseline and comparison values for
several metrics would be straightforward to reidentify.

Cohort statistics require a larger minimum population than ordinary
aggregates, because a cohort combines a metric with self-reported context
and is therefore far more identifying.

## Retention

Normalized events and report snapshots are retained so that a report
stays reproducible and historical periods do not need recollecting.

Raw API responses are not retained indefinitely. Request quota rows are
dropped after a day.

## Platform terms

ROI reads public APIs within their published limits, sends a descriptive
User-Agent, paces requests, and does not circumvent rate limits.

Public GitHub data is not unrestricted. Before operating a public
instance, review GitHub's API terms and any applicable privacy
obligations for your jurisdiction and the jurisdictions of the people
whose activity you analyze. Collecting only public metadata reduces the
exposure but does not eliminate the obligation.

## Contact

Data questions, corrections and removal requests go to the contact
address configured for the instance, or to an issue on the source
repository.
