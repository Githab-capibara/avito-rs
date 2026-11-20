//! Baseline-бенч горячего пути JSON (ADR-12).
//!
//! Запуск: `cargo run --release --example bench_hot_path`
//!
//! Baseline (замер 20.11.2026, эта же машина, opt-level=3 + fat LTO):
//! - typed extract, 50 объявлений / 33.6 КБ: ~140 мкс (до ADR-12: ~205–240 мкс);
//! - typed extract, 200 объявлений / 135 КБ: ~660 мкс (до: ~750–880 мкс);
//! - полный CPU-цикл страницы (extract + filters + seen + CSV): ~570 мкс / ~5.0 мс
//!   на 50 / 500 объявлений.
//!
//! Итог ADR-12: ×1.6 на extract. Замер внутри вариантов (см. docs/design §5.2):
//! `sonic_rs::Value` для `images`/`coords`/`id` дешевле typed-`Vec<(String,String)>`
//! — sonic инлайнит короткие строки в FastStr, поэтому эти поля остаются loose
//! намеренно; выигрыш дал только отказ от eager-парса в fetch и от lossy-копии
//! (`from_utf8_lossy` стоил ~34 мкс на страницу — треть парсинга).
//!
//! Если цифры стали хуже baseline более чем на шум — это регрессия горячего пути.

use std::time::Instant;

use avito_rs::application::filters::apply;
use avito_rs::dto::{FilterCfg, Listing};
use avito_rs::exporters::{csv::CsvExporter, ResultExporter as _};
use avito_rs::extractors::v1_json::V1JsonExtractor;
use avito_rs::extractors::{extract_from_json_str, find_items_node, ExtractorKind};
use avito_rs::storage::SqliteStore;

/// Страница каталога в форме mobile API (`result.catalog.items`).
fn page(n: usize) -> String {
    let mut items = String::new();
    for i in 0..n {
        items.push_str(&format!(
            r#"{{"id":{i},"urlPath":"/krasnodar/telefony/iphone_13_{i}","title":"iPhone 13 128GB черый, идеал",
            "description":"Новый, гарантия, полный комплект.","normalizedPrice":"49 999 ₽",
            "priceDetailed":{{"value":49999,"currency":"RUB"}},"sortTimeStamp":1792348800000,"sellerId":"seller_a",
            "geo":{{"formattedAddress":"Краснодар, ул. Красная"}},"isReserved":false,
            "iva":{{"DateInfoStep":[{{"payload":{{"vas":[]}}}}]}},"coords":{{"lat":45.0,"lng":39.0,"address_user":"Краснодар"}},
            "images":[{{"140x105":"https://img.test/x_{i}.jpg","636x480":"https://img.test/x_{i}.jpg"}}]}}"#
        ));
        if i + 1 < n {
            items.push(',');
        }
    }
    format!(r#"{{"result":{{"catalog":{{"items":[{items}]}}}}}}"#)
}

fn bench<T>(label: &str, iters: usize, mut f: impl FnMut() -> T) {
    f();
    let start = Instant::now();
    for _ in 0..iters {
        std::hint::black_box(f());
    }
    println!("{label:<56} {:>11?} / op", start.elapsed() / iters as u32);
}

/// Прежний путь до ADR-12: eager-парс Value + find_items_node + round-trip.
fn legacy_extract(raw: &str) -> usize {
    let value: sonic_rs::Value = sonic_rs::from_str(raw).expect("valid json");
    let node = find_items_node(&value).expect("items node");
    V1JsonExtractor
        .extract_items(node)
        .expect("extract items")
        .len()
}

/// Полный CPU-цикл страницы: extract + filters + seen + CSV + mark_seen + цены.
fn cpu_cycle(raw: &str, store: &SqliteStore, out: &std::path::Path) {
    let ads = extract_from_json_str(ExtractorKind::V1Json, raw).expect("extract");
    let filtered = apply(&FilterCfg::allow_all(), ads);
    let flags = store.is_seen_batch(&filtered).expect("seen batch");
    let fresh: Vec<Listing> = filtered
        .into_iter()
        .zip(flags)
        .filter(|(_, seen)| !seen)
        .map(|(ad, _)| ad)
        .collect();
    let exp = CsvExporter::new(out.join("avito.csv"));
    exp.save(&fresh).expect("csv");
    store.mark_seen_batch(&fresh).expect("mark seen");
    for ad in &fresh {
        if let Some(price) = ad.price {
            store.set_price(&ad.id, price).expect("price");
        }
    }
}

fn main() {
    println!("=== extract: типизированный путь (прод) vs прежний round-trip ===");
    for n in [50usize, 200] {
        let raw = page(n);
        let iters = 500;
        bench(
            &format!("ТЕКУЩИЙ typed extract ({n} объявл., {} Б)", raw.len()),
            iters,
            || {
                extract_from_json_str(ExtractorKind::V1Json, &raw)
                    .unwrap()
                    .len()
            },
        );
        bench(
            &format!("ПРЕЖНИЙ путь: Value + find_items + round-trip ({n})"),
            iters,
            || legacy_extract(&raw),
        );
    }

    println!("\n=== полный CPU-цикл страницы (extract+filters+db+csv) ===");
    let dir = std::env::temp_dir().join(format!("avito-bench-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let store = SqliteStore::open(&dir.join("bench.db")).expect("db");
    let out = dir.join("out");
    let _ = std::fs::create_dir_all(&out);
    for n in [50usize, 500] {
        let raw = page(n);
        let _ = std::fs::remove_file(out.join("avito.csv"));
        bench(
            &format!("CPU-цикл страницы ({n} объявл.)"),
            5,
            || cpu_cycle(&raw, &store, &out),
        );
    }
}
