# 14. REST API on actix-web instead of axum

- **Status:** Proposed
- **Date:** 2026-11-19
- **Deciders:** @Githab-capibara
- **Related:** [06-rest-api-serve-subcommand.md](./06-rest-api-serve-subcommand.md),
  [15-wreq-emulation-reqwest-to-dev-deps.md](./15-wreq-emulation-reqwest-to-dev-deps.md),
  [../design/01-migration-and-performance-plan.md](../design/01-migration-and-performance-plan.md)

## Context

`src/api/server.rs` (221 lines, feature `api`) serves six endpoints on axum
0.7.9: shared `AppState` behind a watch channel, `Extension(ApiKey)` for the key, `Json(serde_json::json!(…))` for bodies. Three measurements made this a decision, not a default:

1. **This API is a control-plane, not a data-plane.** It is only reachable
   through `serve`, runs at ≈ 0 rps, and its handlers are status/config reads.
   The request-rate difference between axum and actix-web (TechEmpower-class
   thousands of rps) is irrelevant here: the bottleneck is not the framework.
2. **The stack is inconsistent.** The product already uses actix-family
   networking (`wreq`) for the only performance-sensitive path; axum/hyper is a
   second HTTP stack kept alive by the API feature.
3. **Dependency hygiene.** After this change `axum` disappears from `Cargo.lock`
   entirely — including the dead `axum = "0.7"` dev-dependency that no test uses
   (e2e uses a hand-rolled `TcpListener` mock in `tests/e2e_mock.rs`).

## Decision

Replace axum with `actix-web 4.x` behind the same `api` feature, keeping
behaviour byte-identical:

- same six routes, same methods, same `X-Api-Key` semantics (401 otherwise),
  same JSON bodies and status codes;
- state as `web::Data<AppState>`; key check as extractor/middleware;
- `serve` subcommand and `--bind` flag unchanged;
- remove `axum` from `[dependencies]` and from `[dev-dependencies]`;
  `reqwest` moves to `[dev-dependencies]` (see ADR-15).

`tests/integration.rs::api_serve_reports_status` (spawns the binary, polls
`/status`) is the acceptance gate for 1:1 compatibility.

## Consequences

- **Easier:** one HTTP stack in the whole dependency graph (`wreq` +
  `actix-web`), fewer feature/unification surprises, smaller lock file.
- **Easier:** `web::Json<T>` accepts any `DeserializeOwned`, so API bodies no
  longer need `serde_json` in production code (the ADR-09 leftover).
- **Harder:** the port is real work: extractor pattern → middleware, tokio tasks
  → actix actors, graceful shutdown shape changes. ~221 lines to migrate plus
  the `serve` wiring in `main.rs`.
- **Harder:** `actix-web` requires the multi-thread tokio runtime — already the
  case in `main.rs`; no behavioural change expected.
- **Given up:** the framework-level throughput argument for actix — it does not
  apply to a 0 rps control-plane; the reasons are consistency and dependency
  surface.
- **Migration:** `cargo build --features api`, `cargo test --features api`,
  clippy/fmt green; integration test as the contract.

## Alternatives considered

- **Option A: keep axum, bump 0.7 → 0.8** — rejected: keeps two HTTP stacks and
  the dead dev-dependency; the user explicitly asked for actix-web.
- **Option B: hand-rolled HTTP on `wreq`-adjacent primitives** — rejected:
  reinventing routing/auth/graceful shutdown for six endpoints.