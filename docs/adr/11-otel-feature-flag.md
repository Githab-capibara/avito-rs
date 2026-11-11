# 11. OpenTelemetry behind the otel feature flag

- **Status:** Accepted
- **Date:** 2026-11-11
- **Deciders:** @Githab-capibara
- **Related:** [09-sonic-rs-json.md](./09-sonic-rs-json.md)

## Context

The monitor loop emits `tracing` spans (fetch / parse / notify) and six atomic
counters, but only ever writes to stderr. Nothing can observe it from outside
the box: no traces, no metrics, no log shipping.

OpenTelemetry is the answer, but it is heavy: enabling it in the default
dependency graph adds 75 crates (verified with `cargo update --dry-run` on the
`otel` feature) including a gRPC/tonic stack. That cost must not be paid by
everyone who just runs a single binary.

## Decision

Add feature `otel` (off by default) wiring:

- `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp` — OTLP trace, log
  and metric exporters (gRPC/tonic, `with_tonic()`);
- `tracing-opentelemetry` — bridge from existing `tracing` spans to OTLP,
  filtered to the configured level;
- `opentelemetry-appender-tracing` — bridge for logs, deliberately filtered to
  `WARN`+ (info/debug already go to stderr);
- `metrics` + a periodic reader — counter façade for the six existing
  counters in `observability::Metrics`, no-op when the feature is off.

Config keeps two new optional fields, both defaulting to off:

```toml
[observability]
otel_endpoint = ""            # http://collector:4317 or http://collector:4318
otel_metrics_interval_s = 15
```

`init_logging` returns an `OtelHandle` that owns the tracer/meter providers and
shuts them down on drop — dropping it flushes the final batch, so `main` binds
it to `let _otel = ...`.

## Consequences

- **Easier:** any OTLP collector (or Jaeger/Prometheus/Grafana) can now scrape
  the monitor without touching code; spans already existed, only the exporter
  was missing.
- **Easier:** counter instrumentation is one line per site (`metrics::counter!`),
  and the six existing atomic counters stay — `MetricsSnapshot` (status, API,
  tests) keeps working unchanged.
- **Harder:** the caller of `init_logging` must hold the guard alive; dropping
  it early silently drops telemetry. Documented on the function.
- **Harder:** `otel` builds pull in tonic/tonic-build; on this machine that
  also drags `aws-lc-sys`/`core-foundation` into the tree. Expect longer
  `cargo build --features otel` (~1m cold, incremental seconds).
- **Given up:** per-process histogram/quantile metrics (latency distributions)
  — OTLP supports them, but nothing consumes them yet, so only counters ship.
- **Migration:** feature off ⇒ byte-for-byte the previous behaviour; the
  default build does not link any of the new crates. Verified: default `cargo
  build` emits zero warnings and 62 tests pass, same with `--features otel`.

## Alternatives considered

- **Option A: default-on otel** — rejected: +75 crates for a default build,
  including a TLS stack we already pay for once via `wreq`.
- **Option B: Prometheus-only metrics via `axum`** — rejected: it would have
  duplicated the span story (traces have no Prometheus path) and tied metrics
  to the `api` feature, which is also off by default.
- **Option C: structured stderr logs only** — rejected: that is the current
  state; the requirement is external observability.
