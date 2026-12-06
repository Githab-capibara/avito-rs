# 18. Remove unused public surface without changing behavior

- **Status:** Accepted — реализовано 06.12.2026
- **Date:** 2026-12-06
- **Deciders:** @Githab-capibara
- **Related:** ADR-04 (lib/bin split), ADR-11 (OTEL feature flag),
  ADR-17 (phase 5 hot-path polish)

## Context

`shrink-anything` found ten public items with no in-repository callers after
project migration work. The crate publishes library modules through
`src/lib.rs`, so removing every unreferenced `pub` item without judgment would
silently break downstream users. The repository is not published on crates.io,
and GitHub code search found no external `avito_rs` consumers, but exported
library symbols still form an API contract.

Audit separated three groups:

1. clearly internal and unreferenced helpers: `OtelCounter`, `otel::attr`,
   `append_json_line`, `cleanup_interval`, `SharedRedactor`;
2. public helpers that may still be useful to library users:
   `V2HtmlExtractor::decode_string`, `ApiState::subscribe`;
   `FetchedPage::from_json` was already gone before this ADR — ADR-12 rebuilt
   `FetchedPage` around `raw_body` + `OnceLock`, and `from_bytes` replaced it;
3. public metric mutators with observable API semantics:
   `Metrics::inc_notify_errors`, `Metrics::inc_blocks`. Both were removed here
   by mistake and restored later — see [ADR-19](19-restore-metrics-counters.md).

The API contract also exposes six metric fields through `GET /metrics`. Their
presence was not covered by an integration test, so accidental removal of an
incidental method or field would not have failed the suite.

## Decision

Remove group 1 only. Keep group 2 and group 3 as public library surface because
they are plausible consumers of the library API and removing them would create
an avoidable breaking change.

Keep `MetricsSnapshot` fields and the API metrics contract unchanged. Add an
integration test that starts the real `serve` binary and verifies:

- `POST /start` changes status to `Running`;
- `POST /stop` changes status to `Draining`;
- `GET /metrics` returns numeric `pages`, `new_ads`, `fetch_errors`,
  `parse_errors`, `notify_errors`, and `blocks` fields.

Serialize API integration tests with a process-local mutex and allow enough
startup time for concurrent CI workloads. No production behavior changes.

## Consequences

- **Easier:** public API contains no helper known to be unused by the project;
  API response contract has executable regression coverage.
- **Harder:** cleanup is intentionally smaller than the raw `shrink` candidate
  list; uncertain public items remain for semver-aware future decisions.
- **Given up:** 28 lines of clearly unused internal helper code.
- **Migration:** no configuration or data migration; library users see no
  removal of supported metric behavior.

## Alternatives considered

- **Remove all ten candidates:** rejected because public symbols can be used by
  downstream crates and MCP correctly classified them as risky.
- **Keep all candidates:** rejected because internal OTEL/cleanup aliases have
  no consumer or documented contract.
- **Delete metric fields with unused mutators:** rejected because `GET /metrics`
  exposes those fields as part of the REST contract.
