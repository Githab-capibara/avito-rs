# 12. Single-pass typed JSON in the hot path

- **Status:** Accepted
- **Date:** 2026-11-20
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
- Parse the page directly into a typed node (`PageNode` + `CatalogNode` +
  `ResultNode`, mirroring `find_items_node`'s four candidates
  catalog → result.catalog → result → root) from `raw_body` via
  `sonic_rs::from_slice::<PageNode>`, instead of `to_string(node) → from_str`.
  `extract_items` (the `Value` entry) remains as the `v2_html` fallback and
  documents the ADR-09 `from_value` gap.
- Stop parsing eagerly in `fetch_page`: `FetchedPage::body` becomes lazy (parse
  on first access) so HTML-fallback pages are not parsed as JSON at all, and
  `raw_body` stops duplicating the buffer for the JSON path.
- `extract_from_json_str` (tests/golden helper) keeps its signature but calls
  the same single-pass entry, so evals measure the production path.

## Consequences

- **Easier:** catalog hot path ≈ 205–240 µs → ≈ 140 µs per 50-listing page
  (×1.6, measured 20.11.2026) and ≈ 750–880 µs → ≈ 660 µs per 200-listing
  page; the CPU share of the page cycle drops below the network floor at any
  realistic `req_per_min`. Exact numbers, the legacy path and the CPU cycle
  are reproducible via `cargo run --release --example bench_hot_path`.
- **Easier:** two buffer passes less per page: `fetch_page` parses nothing
  eagerly, and `extract` reads bytes directly — `FetchedPage::text()`
  (`from_utf8_lossy`, a ~34 µs copy per 33 KB page) is off the hot path.
- **Harder:** behaviour on malformed upstream types now flows through serde
  defaults instead of the previous permissive node walk. Mitigation: the
  loose fields stay `sonic_rs::Value`, and the new golden dataset
  `evals/datasets/v1/catalog_large_50.json` (~46 KB, `catalog_two_ads`-style
  root excluded) covers the degenerate cases: `id` null, `id` dict,
  non-string values inside `images`, `iva` without `DateInfoStep`.
- **Harder:** `FetchedPage::body` returning lazily is a public API change for
  the `api` feature and tests — all call sites updated in the same commit.
- **Given up:** zero-copy `&str` fields inside `Item` (borrowed deserialization)
  — rejected: `Listing` owns its strings and outlives the page buffer; the
  copy measured at ~1 µs/listing is noise next to the parse itself.
- **Given up (measured, not assumed):** typing `images`/`coords`/`id` into
  `Vec<(String, String)>`-style structs — measured *slower* than
  `Option<sonic_rs::Value>` (97.6 µs vs 85.5 µs per 50 listings): sonic-rs
  inlines short keys in `FastStr`, so the loose `Value` is cheaper than
  `String`-pair allocation. Only `iva` (deepest nested object) was typed.
- **Migration:** no config or CLI changes; `cargo test` (all feature combos in
  CI) + `tests/evals` + `tests/e2e_mock.rs` stay green; benchmark example
  must not regress (§2.1 baseline). Datasets fix found here and kept
  regression-tested: `gen_datasets` no longer round-trips through
  `serde_json::Value` (BTreeMap) — that sorted object keys and broke the
  `first_image` contract in the fixture itself.

## Alternatives considered

- **Option A: keep `from_value` + manual node walk** — rejected: that is the
  status quo, and it is what produces the 33–36 % round-trip tax.
- **Option B: `LazyValue` / `from_slice` raw pointer tricks** — rejected: adds
  unsafe surface for a path already fast enough once the round-trip is gone.
- **Option C: `simd-json`** — rejected: same upstream (sonic-rs) is newer and
  already proven here (×6.6 parse vs serde_json, measured).