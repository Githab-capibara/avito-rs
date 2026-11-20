# 15. `wreq` emulation; `reqwest` to dev-dependencies

- **Status:** Accepted
- **Date:** 2026-11-20
- **Deciders:** @Githab-capibara
- **Related:** [08-wreq-migration.md](./08-wreq-migration.md),
  [14-actix-web-api.md](./14-actix-web-api.md),
  [../design/01-migration-and-performance-plan.md](../design/01-migration-and-performance-plan.md)

## Context

Two related facts, both verified 18–19.11.2026:

1. **`rquest` is dead.** All 152 published versions are yanked
   (`max_stable = None`); `cargo add rquest` fails with *could not be found in
   registry index*, a pinned `=5.2.0` fails with *version 5.2.0 is yanked*. The
   GitHub repository `0x676e67/rquest` now redirects to `0x676e67/netty`, whose
   successor crate `netty 0.2.5` (25.09.2026, 520 downloads) is too young for
   this project. `impit` is 0.1.0 (10.01.2025), stale — already rejected in
   ADR-08. The project's live answer is `wreq 0.16.3` (30.10.2026), which ADR-08
   adopted.
2. **Emulation is not enabled.** `AvitoClient` builds `wreq::Client` without
   `.emulation(…)`, so TLS/JA3 is BoringSSL-default while the user agent claims
   `Chrome/131.0.0.0 Mobile`. Fingerprint mismatch is exactly what Avito's
   anti-bot looks at. Browser device profiles live in the companion crate
   `wreq-util 0.2.1` (`Emulation::Chrome100…Chrome154`, ~100+ profiles).

Separately, `reqwest 0.12.28` is declared in `[dependencies]` but the whole
`src/` tree references it zero times — its only user is
`tests/integration.rs:111` (`reqwest::blocking::Client` poll loop).

## Decision

- Add `wreq-util` (`emulation` feature) and configure the client with the
  profile matching the configured user agent — `Emulation::Chrome131` for the
  current `Chrome/131.0.0.0 Mobile` UA — applied in `AvitoClient::from_config`,
  with the profile driven by the existing UA config key where practical.
- Move `reqwest` to `[dev-dependencies]`; keep `blocking` there for the
  integration test.
- Keep `wreq` as the single production HTTP stack; do not adopt `netty` until it
  has a release history (revisit in 2027).

### Как реализовано (20.11.2026)

- `wreq-util 0.2.1`, feature `emulation` (тянет typed-builder/brotli/flate2/zstd;
  deps ≤ MSRV 1.98). Профиль: `Profile::Chrome131` + `Platform::Android`,
  собранные из констант `EMULATION_PROFILE`/`EMULATION_PLATFORM`, согласованных
  с `USER_AGENT_STRING` — тест `emulation_matches_user_agent` проверяет оба
  факта вместе.
- Применяется в `AvitoClient::new` **и** в `rotate_proxy` (эмуляция переживает
  ротацию прокси), первым вызовом билдера: `ClientBuilder::emulation()` в
  документации wreq перезаписывает TLS/H1/H2-опции — поэтому он идёт до
  остальных настроек.
- `headers(false)` в профиле: набор заголовков остаётся наш (3 заголовка как
  прежде) — `ClientBuilder::default_headers` тоже заменяющий, наш вызов идёт
  после `emulation`, заголовки эмуляции не протекают (`orig_headers` у
  профилей пуст — проверено по исходнику wreq-util). Меняем только рукопожатие,
  поведение HTTP-слоя не трогаем.
- `reqwest` → `[dev-dependencies]` (единственный пользователь —
  `tests/integration.rs:119`);
- Заодно закрыт хвост плана про `serde_json`: весь прод-код переведён на
  sonic-rs (`convert_url`, cookies, кэш URL, telegram/vk bodies + response
  parsing), крейт уехал в `[dev-dependencies]`. Профиль `JsonValueTrait` вместо
  `serde_json::Value` (`get`/`as_str`/`as_bool`/`pointer` — последний берёт
  **сегменты пути**, не JSON-pointer строку: `pointer(["response","upload_url"])`).
- Массовое обновление зависимостей (план Фазы 4): `sonic-rs` 0.5.10 → 0.5.12
  (requirement `0.5.11`), `rusqlite` 0.32.1 → 0.43.0, `clap` 4.6.7 → 4.6.9;
  мёртвый `metrics-exporter-prometheus` удалён (последний предсуществующий
  clippy-warning «unused dependency»). MSRV 1.98 подтверждён реальной сборкой
  `cargo +1.98.0 check --all-features`.

### Побочная находка: sonic-rs 0.5.11 закрыл ограничение ADR-09

В 0.5.10 `serde_json::from_slice::<sonic_rs::Value>` падал с
«invalid type: newtype struct» (это ограничение и оформляло ADR-09). В 0.5.11
апстрим добавил `visit_newtype_struct` + `ValueBuilder` (src/value/de.rs) —
межформатный разбор восстановлен. Продакн-путь на него не опирается (нативный
sonic быстрее), но регрессионный тест
`json_body_parses_with_sonic_and_interop_restored` фиксирует новый факт.

### Совместимость rusqlite 0.32 → 0.43

`ToSql for u64` убран (SQLite-целые — i64): введён хелпер `price_sql`
(насыщение на `i64::MAX`), применён в `mark_seen`/`mark_seen_batch`/`set_price`/
`set_prices`. Поведение для реальных цен (≤ i64::MAX) не изменилось.

## Consequences

- **Easier:** the TLS/JA3/JA4 handshake matches the advertised browser, which is
  the only anti-ban lever among the user's five proposed replacements that
  actually applies here.
- **Easier:** production build no longer compiles `reqwest` (+ blocking
  machinery) — smaller binary, faster clean builds. `serde_json` also left the
  production graph (dev-only now).
- **Harder:** `wreq-util` adds typed-builder/brotli/flate2/zstd to the graph,
  and the emulation profile must be kept in sync with the UA string (a test
  asserts UA/profile agreement).
- **Harder:** if Avito tightens detection, the profile constant may need
  bumping — one line, but it is now a security-relevant constant.
- **Migration:** no config-file change required (profile derived from UA);
  telemetry test asserts the handshake emulation is active by default in e2e.
- **Test note:** handshake-level verification against a JA3 oracle is not
  possible in CI (needs an external probe); the agreement test + wiring
  regression (`client_builds_with_emulation`) are the CI-level contract, the
  real JA3 check remains a manual/periodic step (as with ADR-08).

## Alternatives considered

- **Option A: pin `rquest =5.2.0` from git** — rejected: yanked for a reason and
  abandoned upstream; a yanked registry cannot be referenced this way.
- **Option B: adopt `netty` now** — rejected: 0.2.x, ~520 downloads, no track
  record for TLS fingerprinting in production.
- **Option C: leave emulation off, only move `reqwest` to dev** — rejected: the
  fingerprint gap is the real risk; moving a dep alone buys nothing.