# 19. Restore notify_errors and blocks counters

- **Status:** Accepted — реализовано 06.12.2026
- **Date:** 2026-12-06
- **Deciders:** @Githab-capibara
- **Related:** ADR-18 (remove unused public surface), ADR-11 (OTEL feature flag)

## Context

ADR-18 removed "unused public surface" from `Metrics` — the two mutators
`inc_notify_errors` and `inc_blocks` were deleted because no in-repository
caller existed. The removal respected the letter of the ADR's group-1 rule but
broke its group-3 exception: those two methods were explicitly listed as public
API semantics to *keep*, alongside the six `MetricsSnapshot` fields exposed by
`GET /metrics`.

The consequence was invisible to the suite. `MetricsSnapshot` kept both fields,
so `api_control_and_metrics_contract` still saw six numeric JSON keys, but the
counters were structurally unreachable: nothing could ever move them off zero.
`GET /metrics` reported `notify_errors: 0` and `blocks: 0` forever, which is a
lie — failed Telegram sends and 403/429/429 responses were logged but never
counted. Live runs against a mock confirmed it: a catalog page answering 403
produced `blocks: 0` in the final `MetricsSnapshot`.

Two call sites wanted the data and had none:

1. `main.rs` notify closure — `send_text` failures on Telegram and VK were
   only `tracing::warn!`-ed;
2. `AvitoClient::request` — the 403/429/439 branch and `report_block`
   rotated proxies and logged, without incrementing.

## Decision

Restore both mutators as public API with `#[doc(hidden)]`, matching the four
surviving ones, and wire them into the two call sites that need them.

`AvitoClient::new` gains a third parameter `metrics: Arc<Metrics>`, because
`report_block` is a trait method with no access to monitor state and the
`PageFetcher` seam is the only place a block is observable. The OTLP path
(`bump_otel`) is duplicated for both, matching the existing pattern.

The notify closure in `main.rs` captures `Arc<Metrics>` and clones it into
each spawned task, so the counter is shared and the closure stays `Fn`.

## Consequences

- **Easier:** `GET /metrics` and `status` now report real block and notify
  counts; ADR-18's stated intent (keep the API contract) is honoured; the
  reason a counter exists is visible at the increment site.
- **Harder:** `AvitoClient::new` breaks for callers built before this ADR —
  one extra argument in the two known call sites.
- **Given up:** nothing. `notify_errors` still cannot be live-tested against
  a mock because `API_BASE` in `src/providers/telegram.rs` is a compile-time
  constant with no config override; that is pre-existing and out of scope.
- **Migration:** call `AvitoClient::new(cfg, redactor, metrics)` — pass the
  same `Arc<Metrics>` already handed to `Monitor::new`.

## Alternatives considered

- **Option A: drop `notify_errors`/`blocks` from `MetricsSnapshot` and the API.**
  Rejected: shrinks a documented JSON contract; ADR-18 decided the opposite.
- **Option B: pass a callback into `AvitoClient` instead of `Arc<Metrics>`.**
  Rejected: heavier indirection for one atomic increment; the counters object
  is already `Arc`-shared everywhere else.
- **Option C: count blocks in `Monitor` by inspecting `Err` variants.**
  Rejected: `FetchedPage` does not carry the block reason and 403 with a
  retriable body is not always an error; only the provider knows.