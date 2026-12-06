# 14. REST API on actix-web instead of axum

- **Status:** Accepted
- **Date:** 2026-11-20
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

### Как реализовано (20.11.2026)

- `actix-web 4.20.0`, optional, `default-features = false`, только `macros`
  (без compress/cookies/ws/http2-фич — API их не использует). `axum` ушёл из
  `Cargo.toml` **и** из `Cargo.lock`.
- `src/api/server.rs` переписан: `ApiState` без изменений; `router(state, key)`
  заменён на `config(&mut ServiceConfig)`; ключ — `Data<ApiKey>` в `App` +
  экстрактор `impl FromRequest for ApiKey` (401 + `{"error": …}` через
  `ResponseError`), пустой ключ по-прежнему отключает проверку.
- `serve` в `main.rs`: `HttpServer::new(…).run()` + `ServerHandle::stop(true)`
  на Ctrl+C (замена `with_graceful_shutdown`).
- Тела ответов (`{"ok":true}`, `{"ok":true,"urls":N}`, `{"error":…}`) — свои
  `Serialize`-структуры вместо `serde_json::json!` (ADR-14 обещал: прод-код
  API больше не тянет `serde_json`).
- Тесты: портированы `state_transitions`/`empty_key_disables_gate`/
  `matching_key_passes` + два новых на экстрактор (`TestRequest`):
  401-JSON-контракт и пропуск верного/пустого ключа.

### Проверено 1:1 (ручной прогон против живого сервера + интеграционный тест)

| Проверка | Результат |
|---|---|
| `GET /status`, `/metrics`, `/config`, `/urls` без ключа | 200, тела как у axum |
| `POST /start`, `PUT /urls` без/с неверным ключом | 401 `{"error":"invalid or missing X-Api-Key"}` |
| верный ключ | 200 `{"ok":true}` / `{"ok":true,"urls":1}` |
| `tests/integration.rs::api_serve_reports_status` | ok |
| матрица фич (default 53, api 58, xlsx 57, html-fallback 60, combo 69, all 71) | зелёная |

Единственное отличие от axum: текст ошибки разбора битого JSON на `PUT /urls`
зависит от парсера фреймворка (форма ответа restored — `{"message": …}` + 400,
через `JsonConfig::error_handler`); текст как таковой контрактом API никогда
не был.

## Consequences

- **Easier:** one HTTP stack in the whole dependency graph (`wreq` +
  `actix-web`), fewer feature/unification surprises, smaller lock file —
  verified: `axum` and its ~25 transitive crates are gone from `Cargo.lock`.
- **Easier:** `web::Json<T>` accepts any `DeserializeOwned`, so API bodies no
  longer need `serde_json` in production code (the ADR-09 leftover) — and with
  ADR-15's work `serde_json` is no longer a production dependency at all.
- **Harder:** the port is real work: extractor pattern → middleware, tokio tasks
  → actix actors, graceful shutdown shape changes. ~221 lines to migrate plus
  the `serve` wiring in `main.rs`.
- **Harder:** `actix-web` requires the multi-thread tokio runtime — already the
  case in `main.rs`; no behavioural change expected.
- **Given up:** the framework-level throughput argument for actix — it does not
  apply to a 0 rps control-plane; the reasons are consistency and dependency
  surface.
- **Migration:** `cargo build --features api`, `cargo test --features api`,
  clippy/fmt green; integration test as the contract. MSRV verified with a real
  `cargo +1.98.0 check --all-features` (actix-web declares 1.89, wreq-util 1.98,
  rusqlite 0.43 — 1.89; all ≤ our 1.98).

## Alternatives considered

- **Option A: keep axum, bump 0.7 → 0.8** — rejected: keeps two HTTP stacks and
  the dead dev-dependency; the user explicitly asked for actix-web.
- **Option B: hand-rolled HTTP on `wreq`-adjacent primitives** — rejected:
  reinventing routing/auth/graceful shutdown for six endpoints.