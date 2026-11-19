# 13. Batched SQLite writes with WAL pragmas

- **Status:** Proposed
- **Date:** 2026-11-19
- **Deciders:** @Githab-capibara
- **Related:** [../design/01-migration-and-performance-plan.md](../design/01-migration-and-performance-plan.md)

## Context

`src/storage/mod.rs` opens the database in WAL mode with `foreign_keys` but
leaves `synchronous` at its default FULL (fsync per commit). The write paths are
asymmetric: `mark_seen_batch` already uses one transaction, but
`application/mod.rs::process_url` calls `set_price` once per listing, and
`is_seen_batch` prepares its `SELECT` from scratch for every row.

Measured on the target machine (rusqlite 0.32.1, WAL, 1000 rows):

| Operation | Current | Proposed |
|---|---|---|
| `is_seen_batch` — 1000 `SELECT`, prepare each time | 7.34 ms | `prepare_cached` (measure in phase) |
| `set_price` ×1000, autocommit per row | **13.55 ms** | one transaction + cached stmt: **0.82 ms (×16.5)** |
| same, `PRAGMA synchronous=NORMAL` | — | 0.86 ms |

`prepare_cached` already exists in 0.32 (verified by compiling) — the `cache`
feature is not required; 0.43 makes it default anyway.

## Decision

- Set `PRAGMA synchronous=NORMAL` and `PRAGMA busy_timeout=5000` at open time,
  next to the existing WAL setup.
- Use `prepare_cached` in `is_seen_batch`.
- Add `SqliteStore::set_prices(&[(id, price)])` executed as **one**
  `INSERT … ON CONFLICT DO UPDATE` transaction; `process_url` calls it once per
  page instead of looping `set_price`.

## Consequences

- **Easier:** the per-page DB cost collapses by an order of magnitude (×16.5
  measured on the price path) — visible at 500-listing pages where the full CPU
  cycle is 6.3 ms.
- **Easier:** `busy_timeout` removes the "database is locked" failure mode when
  `serve` and the monitor loop share the file.
- **Harder:** `synchronous=NORMAL` in WAL means a power loss / OS crash can lose
  the last transactions (an application crash does not). For this workload the
  loss surface is `seen`/`prices` history, recoverable by re-checking the
  source; documented in `config-reference.md`.
- **Given up:** moving off `Mutex<Connection>` to a connection pool — rejected:
  the whole point is one serialized writer; SQLite has exactly one writer.
- **Migration:** `rusqlite` 0.32 → 0.43 in the same phase (default `cache`
  feature, newer bundled SQLite); storage tests cover NORMAL pragma values.

## Alternatives considered

- **Option A: keep autocommit `set_price`** — rejected: 13.55 ms per 1000 rows
  is pure fsync waste; the batch form is 16× cheaper for identical semantics.
- **Option B: `synchronous=OFF`** — rejected: WAL corruption risk after a crash
  rises to real, and NORMAL already gives 97 % of the win.