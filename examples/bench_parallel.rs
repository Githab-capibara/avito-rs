//! Baseline-бенч масштабирования: несколько страниц параллельно (4C/8T).
//!
//! Запуск: `cargo run --release --example bench_parallel`
//!
//! Baseline (19.11.2026): 4 страницы по 50 объявл. — 798 мкс последовательно,
//! 403 мкс в 4 потоках (×1.98); 4 страницы по 500 — 10.49 мс → 4.67 мс (×2.25).

use std::time::Instant;

use avito_rs::extractors::{extract_from_json_str, ExtractorKind};

fn page(n: usize, seed: usize) -> String {
    let mut items = String::new();
    for i in 0..n {
        let sid = seed * 100_000 + i;
        items.push_str(&format!(
            r#"{{"id":{sid},"urlPath":"/krasnodar/telefony/iphone_13_{i}","title":"iPhone 13 128GB черый, идеал",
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
    println!("{label:<52} {:>11?} / op", start.elapsed() / iters as u32);
}

fn extract_all(pages: &[String]) -> usize {
    pages
        .iter()
        .map(|p| {
            extract_from_json_str(ExtractorKind::V1Json, p)
                .unwrap()
                .len()
        })
        .sum()
}

fn main() {
    for n in [50usize, 500] {
        let pages: Vec<String> = (0..4).map(|p| page(n, p)).collect();
        let total: usize = pages.iter().map(|p| p.len()).sum();
        println!(
            "=== 4 страницы по {n} объявлений, {total} байт суммарно ({}) ===",
            if n == 50 {
                "как цикл по 4 URL"
            } else {
                "стресс"
            }
        );
        bench(
            "последовательно (extract ×4)",
            if n == 50 { 20 } else { 5 },
            || extract_all(&pages),
        );
        bench(
            "4 потока (thread::scope)",
            if n == 50 { 20 } else { 5 },
            || {
                std::thread::scope(|s| {
                    let handles: Vec<_> = pages
                        .iter()
                        .map(|p| {
                            s.spawn(move || {
                                extract_from_json_str(ExtractorKind::V1Json, p)
                                    .unwrap()
                                    .len()
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().unwrap())
                        .sum::<usize>()
                })
            },
        );
        println!();
    }
}
