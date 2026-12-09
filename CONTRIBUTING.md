# Contributing

## Before you start

ROI is a research tool. Its value is the honesty of its measurements, not
the number of metrics it reports. A change that adds a metric without
defining its limitations makes the project worse.

Run `make lint` before pushing. `make install-hooks` installs a pre-push
hook that does this.

## Non-negotiables

These are enforced by tests. A change that breaks one should change the
test only if the reasoning in `docs/decisions.md` is genuinely wrong.

**Missing data is never zero.** Every metric carries a `Coverage` state.
If you add a metric, decide what unavailable, unsupported and observed
zero each mean for it.

**Never divide by a zero baseline.** Use the `Ratio` type. There is no
path that produces an infinity or a percentage of zero.

**Never promote an inference to a fact.** Identity associations carry
evidence and confidence. A name match is not evidence.

**Never present a lifetime total as period activity.** Cumulative
readings go to `cumulative_snapshots` with a collection date.

**Never add an aggregate productivity score.** The dimensions are
independent and may disagree. That disagreement is a finding, not a bug.

**Never infer AI usage.** Not from activity, commit messages, or style.
Self-reported only, and labelled.

## Adding a metric

1. Add a `MetricDef` to `roi-metrics::catalog` with a real definition,
   provenance, and limitations. A test asserts all three are substantive,
   and it has already caught a metric shipped with a throwaway caveat.
2. Set `direction` honestly. If an increase is not an improvement, say
   so, and the report will not colour it as growth.
3. Set `implemented: false` until collection is wired up. It will appear
   in reports as unsupported rather than silently missing.
4. Wire it in `roi-cli::metrics`, attaching the coverage of the source it
   came from.
5. Test the zero case, the missing-data case, and the period boundary.

## Adding a source adapter

1. **Research the real API first.** Query it. Record what you found in
   `docs/api-research.md` with the command that shows it. Do not assume a
   registry exposes historical ownership, downloads or publication
   events, and do not trust documentation over observation.
2. Implement `SourceAdapter` with honest `completeness_notes` and
   `attribution_notes`. These are rendered in reports.
3. Normalize into `roi_core::Event`. Do not compute metrics.
4. Return `CollectionOutcome::failed` on error, never a zero. One dead
   source must not prevent a report.
5. Add wire-format tests using responses captured verbatim from the live
   API, including the awkward cases: nulls, missing fields, empty
   collections, and errors arriving with a success status.
6. Respect the platform's terms and rate limits. Send a descriptive
   User-Agent and pace requests.

## Testing

Tests must not contact live third-party APIs. Capture a real response,
paste it into a test, and assert on the parse.

Prefer a test that encodes a decision over one that encodes current
behaviour. `growth_from_zero_is_not_an_infinite_multiplier` explains
itself; `test_ratio_2` does not.

When live data contradicts a test, the live data is usually right.
Two real bugs in this project were found that way, both documented in
`docs/decisions.md`.

## Commit messages

Explain why, not what. The diff shows what changed.

## Scope

Do not add: a leaderboard, a single productivity score, AI-usage
detection, or any feature that encourages manufacturing GitHub activity.

The goal is investigation, not engagement.
