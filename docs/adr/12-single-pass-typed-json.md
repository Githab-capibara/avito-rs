# 12. Single-pass typed JSON in the hot path

- **Status:** Proposed
- **Date:** 2026-11-19
- **Deciders:** @Githab-capibara
- **Related:** [09-sonic-rs-json.md](./09-sonic-rs-json.md),
  [../design/01-migration-and-performance-plan.md](../design/01-migration-and-performance-plan.md)

## Context

`V1JsonExtractor::extract_items` (`src/extractors/v1_json.rs:197`) converts the
already-parsed `items` node back to text and parses it again, because ADR-09
recorded that `sonic_rs::from_value` cannot build a struct with an
`Option<sonic_rs::Value>` field ("invalid type: newtype struct"). That
round-trip plus the eager `from_slice` in `fetch_page`
(`src/providers/mod.rs:50`) parses every catalog page twice and serializes it
once in between.

Measured on the target machine (release, `opt-level=3`, fat LTO), catalog
pages:

| Path | 50 listings / 29.5 KB | 200 listings / 118 KB |
|---|---|---|
| `sonic_rs::from_str::<Value>` (floor) | 38.9 µs | 219 µs |
| current `extract` (parse → `to_string` → `from_str`) | 202.7 µs | 1.058 ms |
| — of which pure round-trip | 67.0 µs (33 %) | 380 µs (36 %) |
| typed `from_str::<Page>` (zero copies) | 104.7 µs | 433 µs |
| actual runtime path (`from_slice` + extract) | ≈ 242 µs | ≈ 1.28 ms |

The ADR-09 limitation is narrower than documented: verified against
`sonic-rs 0.5.11`, `sonic_rs::from_str::<Struct>` (not `from_value`) accepts
`Option<sonic_rs::Value>` fields and produces `Number(Number(5))`-style values
unchanged. So the round-trip is avoidable in principle.

## Decision

Replace the two-pass hot path with a single typed pass:

- `Item` keeps its exact field set; loose fields that mirror the upstream
  "int | dict | None" shape (`id`, `iva`, `images`, `coords`) stay
  `Option<sonic_rs::Value>` with `#[serde(default)]`, so `normalize_id`,
  `extract_seller_slug` and friends keep working unchanged.
- Parse `ItemsResponse` directly from the page text:
  `sonic_rs::from_str::<ItemsResponse>` (or `from_slice_unchecked` after a
  one-time UTF-8 validation) from `raw_body`, instead of
  `to_string(node) → from_str`.
- Stop parsing eagerly in `fetch_page`: `FetchedPage::body` becomes lazy (parse
  on first access) so HTML-fallback pages are not parsed as JSON at all, and
  `raw_body` stops duplicating the buffer for the JSON path.
- `extract_from_json_str` (tests/golden helper) keeps its signature but calls
  the same single-pass entry, so evals measure the production path.

## Consequences

- **Easier:** catalog hot path ≈ 242 µs → ≈ 105 µs per 50-listing page (×2.3) and
  ≈ 1.28 ms → ≈ 433 µs per 200-listing page (×2.9); the CPU share of the page
  cycle drops below the network floor at any realistic `req_per_min`.
- **Easier:** one buffer copy less per page; `sonic_rs` no longer needs the
  string formatter on the hot path, shrinking the release build slightly.
- **Harder:** behaviour on malformed upstream types now flows through serde
  defaults instead of the previous permissive node walk. Mitigation: the
  loose fields stay `sonic_rs::Value`, and the golden datasets gain the
  degenerate cases (`id` as int / string / dict / bool, missing `items`,
  `null` coords).
- **Harder:** `FetchedPage::body` returning lazily is a public API change for
  the `api` feature and tests — all call sites updated in the same commit.
- **Given up:** zero-copy `&str` fields inside `Item` (borrowed deserialization)
  — rejected: `Listing` owns its strings and outlives the page buffer; the
  copy measured at ~1 µs/listing is noise next to the parse itself.
- **Migration:** no config or CLI changes; `cargo test` (all feature combos in
  CI) + `tests/evals` + `tests/e2e_mock.rs` must stay green; benchmark example
  must not regress (§2.1 baseline).

## Alternatives considered

- **Option A: keep `from_value` + manual node walk** — rejected: that is the
  status quo, and it is what produces the 33–36 % round-trip tax.
- **Option B: `LazyValue` / `from_slice` raw pointer tricks** — rejected: adds
  unsafe surface for a path already fast enough once the round-trip is gone.
- **Option C: `simd-json`** — rejected: same upstream (sonic-rs) is newer and
  already proven here (×6.6 parse vs serde_json, measured).