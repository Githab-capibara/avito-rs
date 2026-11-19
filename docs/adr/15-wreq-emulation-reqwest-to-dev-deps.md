# 15. `wreq` emulation; `reqwest` to dev-dependencies

- **Status:** Proposed
- **Date:** 2026-11-19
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

## Consequences

- **Easier:** the TLS/JA3/JA4 handshake matches the advertised browser, which is
  the only anti-ban lever among the user's five proposed replacements that
  actually applies here.
- **Easier:** production build no longer compiles `reqwest` (+ blocking
  machinery) — smaller binary, faster clean builds.
- **Harder:** `wreq-util` adds typed-builder/brotli/flate2/zstd to the graph,
  and the emulation profile must be kept in sync with the UA string (a test
  asserts UA/profile agreement).
- **Harder:** if Avito tightens detection, the profile constant may need
  bumping — one line, but it is now a security-relevant constant.
- **Migration:** no config-file change required (profile derived from UA);
  telemetry test asserts the handshake emulation is active by default in e2e.

## Alternatives considered

- **Option A: pin `rquest =5.2.0` from git** — rejected: yanked for a reason and
  abandoned upstream; a yanked registry cannot be referenced this way.
- **Option B: adopt `netty` now** — rejected: 0.2.x, ~520 downloads, no track
  record for TLS fingerprinting in production.
- **Option C: leave emulation off, only move `reqwest` to dev** — rejected: the
  fingerprint gap is the real risk; moving a dep alone buys nothing.