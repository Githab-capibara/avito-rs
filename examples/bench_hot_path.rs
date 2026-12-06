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
//! Фаза 5 (замер 20.11.2026, `taskset -c 2,3`, минимум из 7 прогонов — машина
//! под нагрузкой AyuGram/композитора, мелкие замеры иначе дают разброс ×3):
//! - `filters::apply` одним проходом vs прежняя цепочка из 8 проходов:
//!   86 vs 135 мкс (50), 338 vs 537 (200), 834 vs 1338 (500) — **×1.54–1.6**
//!   на реальном наборе фильтров; на пустом конфиге оба ≈ цена переноса;
//! - CPU-цикл теперь 175 мкс / 1.70 мс (было ~570 / ~5.0): бенч приведён к
//!   реальному пути `run_once` — батчи `set_prices`/`mark_seen_batch`
//!   ADR-13 вместо записи по строке (это и дало основную часть).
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

/// Замер с усреднением по минимуму: машина (AyuGram + композитор + 6.5 ГБ в
/// swap) даёт разброс до ×3 между прогонами, поэтому берём лучший из `passes`
/// замеров — так же сравнимы оба варианта внутри одного прогона.
fn bench<T>(label: &str, iters: usize, mut f: impl FnMut() -> T) {
    f();
    let mut best = std::time::Duration::MAX;
    for _ in 0..7 {
        let start = Instant::now();
        for _ in 0..iters {
            std::hint::black_box(f());
        }
        best = best.min(start.elapsed());
    }
    println!("{label:<56} {:>11?} / op", best / iters as u32);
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

/// Прежний путь фильтров до Фазы 5: восемь независимых проходов цепочкой
/// (каждый пересобирает `Vec`, `search_text()` считается заново в каждом
/// словарном фильтре).
fn chain_filters(cfg: &FilterCfg, ads: Vec<Listing>) -> Vec<Listing> {
    let mut ads = ads;
    let min = cfg.min_price;
    let max = cfg.max_price.filter(|m| *m > 0).unwrap_or(u64::MAX);
    if min > 0 || max != u64::MAX {
        ads.retain(|ad| {
            let v = ad.price.unwrap_or(0);
            v >= min && v <= max
        });
    }
    let run_words = |ads: Vec<Listing>, raw: &[String], white: bool| -> Vec<Listing> {
        if raw.is_empty() {
            return ads;
        }
        let words: Vec<String> = raw
            .iter()
            .map(|w| w.trim().to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        if words.is_empty() {
            return ads;
        }
        ads.into_iter()
            .filter(|ad| {
                let text = ad.search_text();
                words.iter().any(|w| text.contains(w.as_str())) == white
            })
            .collect()
    };
    ads = run_words(ads, &cfg.keywords_black, false);
    ads = run_words(ads, &cfg.keywords_white, true);
    if let Some(geo) = cfg
        .region
        .as_ref()
        .map(|g| g.trim().to_lowercase())
        .filter(|g| !g.is_empty())
    {
        ads.retain(|ad| {
            ad.formatted_address
                .as_deref()
                .is_some_and(|a| a.to_lowercase().contains(&geo))
        });
    }
    let bad: Vec<String> = cfg
        .sellers_blacklist
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if !bad.is_empty() {
        ads.retain(|ad| {
            ad.seller_id
                .as_deref()
                .is_none_or(|s| !bad.iter().any(|b| s == b))
        });
    }
    if cfg.max_age_sec > 0 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i128::from(u64::try_from(d.as_millis()).unwrap_or(0)))
            .unwrap_or(0);
        ads.retain(|ad| {
            let Some(stamp) = ad.sort_time_stamp else {
                return false;
            };
            now.saturating_sub(i128::from(stamp)) <= i128::from(cfg.max_age_sec) * 1000
        });
    }
    if cfg.ignore_reserved {
        ads.retain(|ad| !ad.is_reserved);
    }
    if cfg.ignore_promotion {
        ads.retain(|ad| !ad.is_promotion);
    }
    ads
}

/// Полный CPU-цикл страницы: extract + filters + seen + CSV + mark_seen + цены.
///
/// Зеркалит `Monitor::run_once`: батчи `is_seen_batch`/`mark_seen_batch`/
/// `set_prices` (ADR-13) — не по одной записи на объявление.
fn cpu_cycle(raw: &str, store: &SqliteStore, out: &std::path::Path) {
    let ads = extract_from_json_str(ExtractorKind::V1Json, raw).expect("extract");
    let filtered = apply(&HEAVY_FILTERS, ads);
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
    let updates: Vec<(&str, u64)> = fresh
        .iter()
        .filter_map(|ad| ad.price.map(|p| (ad.id.as_str(), p)))
        .collect();
    store.set_prices(&updates).expect("prices");
}

/// Реальный набор фильтров (непустой конфиг: слова, регион, продавцы, возраст).
static HEAVY_FILTERS: std::sync::LazyLock<FilterCfg> = std::sync::LazyLock::new(|| FilterCfg {
    min_price: 1_000,
    max_price: Some(120_000),
    keywords_black: vec!["битый".to_owned(), "под запчасти".to_owned()],
    keywords_white: vec!["iphone".to_owned(), "samsung".to_owned()],
    region: Some("Краснодар".to_owned()),
    sellers_blacklist: vec!["spammer".to_owned()],
    max_age_sec: 86_400,
    ignore_reserved: true,
    ignore_promotion: true,
    ..FilterCfg::allow_all()
});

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

    println!("\n=== filters: пустой конфиг vs реальный набор (Фаза 5) ===");
    for n in [50usize, 200, 500] {
        let ads = extract_from_json_str(ExtractorKind::V1Json, &page(n)).expect("extract");
        let iters = 500;
        bench(
            &format!("apply без фильтров ({n} объявл.)"),
            iters,
            || apply(&FilterCfg::allow_all(), ads.clone()).len(),
        );
        bench(
            &format!("apply с фильтрами ({n} объявл.)"),
            iters,
            || apply(&HEAVY_FILTERS, ads.clone()).len(),
        );
        bench(
            &format!("ПРЕЖНИЙ filters: 8 проходов цепочкой ({n})"),
            iters,
            || chain_filters(&HEAVY_FILTERS, ads.clone()).len(),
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
