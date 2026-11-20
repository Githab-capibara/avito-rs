//! Регенерация JSON-датасетов `evals/datasets/v1/*.json` из Rust-фикстур.
//!
//! Даты-тесты (`datasets`) читают файлы, поэтому они должны лежать в git.
//! Обновить: `cargo test --test gen_datasets -- --ignored`.

use std::path::Path;

#[path = "evals/fixtures.rs"]
#[allow(dead_code)]
mod fixtures;

#[test]
#[ignore = "run manually: cargo test --test gen_datasets -- --ignored"]
fn regenerate_datasets() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/datasets/v1");
    std::fs::create_dir_all(&dir).unwrap();

    let page = fixtures::raw_page();
    let expected: Vec<serde_json::Value> = fixtures::EXPECTED
        .iter()
        .map(|(id, price, title)| serde_json::json!({ "id": id, "price": price, "title": title }))
        .collect();

    write(
        &dir,
        "catalog_two_ads.json",
        &serde_json::to_string_pretty(&serde_json::from_str::<serde_json::Value>(&page).unwrap())
            .unwrap(),
    );
    write(
        &dir,
        "catalog_price_drop.json",
        &serde_json::to_string_pretty(
            &serde_json::from_str::<serde_json::Value>(&fixtures::raw_page_cheap_only()).unwrap(),
        )
        .unwrap(),
    );
    write(
        &dir,
        "expected_listings.json",
        &serde_json::to_string_pretty(&expected).unwrap(),
    );

    // Реалистичная страница 30–120 КБ: numeric id как у настоящего API,
    // camelCase-поля, шумовые ключи 154-полевой схемы и деградированные
    // случаи (id null/dict, images с числом, iva без DateInfoStep, coords
    // с лишними полями) — устойчивость typed-пара (ADR-12).
    let raw_large = large_catalog(50);
    // Пишем СЫРОЙ JSON: round-trip через `serde_json::Value` даёт BTreeMap,
    // который сортирует ключи — порядок `images` (`first_image` берёт первый
    // ключ, сематика оригинала) коррумпируется. Поэтому только валидация.
    serde_json::from_str::<serde_json::Value>(&raw_large).expect("large catalog is valid json");
    write(&dir, "catalog_large_50.json", &raw_large);

    let large_expected: Vec<serde_json::Value> = (0..50usize)
        .filter_map(|i| {
            // Правила генерации: битые id (null / dict) не дают объявления.
            if i == 48 || i == 49 {
                return None;
            }
            Some(serde_json::json!({
                "id": (900_000_000 + i as u64).to_string(),
                "price": 40_000 + i,
                "title": format!("iPhone {i} 128GB черный, идел"),
                "is_promotion": i % 7 == 0,
            }))
        })
        .collect();
    assert_eq!(large_expected.len(), 48, "два битых элемента отброшены");
    write(
        &dir,
        "expected_large_50.json",
        &serde_json::to_string_pretty(&large_expected).unwrap(),
    );
}

/// Страница в форме mobile API (`result.catalog.items`) с `n` объявлениями:
/// реалистичные размеры полей, camelCase, шум 154-полевой схемы и деградации.
fn large_catalog(n: usize) -> String {
    let mut items = String::new();
    for i in 0..n {
        // Каждый 7-й элемент — продвигаемый (`iva.DateInfoStep[].payload.vas`).
        let iva = if i % 7 == 0 {
            format!(
                r#""iva":{{"DateInfoStep":[{{"finishTime":1792348800000,"payload":{{"vas":[{{"title":"Продвинуто","mobileAppUrl":"/xl/services/promotion"}}],"itemId":{i}}},"startTime":1792348800000}}]}},"#
            )
        } else if i % 3 == 0 {
            r#""iva":{"DateInfoStep":[{"payload":{"vas":[]}}]},"#.to_owned()
        } else {
            r#""iva":{"DateInfoStep":[]},"#.to_owned()
        };
        // Последние два элемента — деградированные id (null и dict).
        let id_field = match i {
            x if x == n - 2 => r#""id":null,"#.to_owned(),
            x if x == n - 1 => r#""id":{"id":777,"urlPath":"/dict"},"#.to_owned(),
            _ => format!(r#""id":{},"#, 900_000_000 + i),
        };
        // `images` с нестроковым значением у каждого 5-го (loose-поле терпит).
        let images = if i % 5 == 0 {
            format!(
                r#""images":[{{"140x105":"https://img.test/x_{i}.jpg","640x480":"https://img.test/x_{i}.jpg","1280x960":42}}]"#
            )
        } else {
            format!(
                r#""images":[{{"140x105":"https://img.test/x_{i}.jpg","640x480":"https://img.test/x_{i}.jpg"}}]"#
            )
        };
        items.push_str(&format!(
            concat!(
                r#"{{{id}"urlPath":"/krasnodar/telefony/iphone_13_{i}","title":"iPhone {i} 128GB черный, идел","#,
                r#""description":"Новый, полный комплект, гарантия {i} года. Торг у кассы.","#,
                r#""normalizedPrice":"{} ₽","priceDetailed":{{"value":{},"currency":"RUB","title":"{} ₽"}},"#,
                r#""sortTimeStamp":1792348800000,"sellerId":"seller_{}","sellerName":"Магазин {}","#,
                r#""geo":{{"formattedAddress":"Краснодар, ул. Красная, {i}","coordinates":{{"latitude":45.0,"longitude":39.0}}}},"#,
                r#""isReserved":{},"categoryId":14,"outputType":"catalog","isVerifiedSeller":true,"#,
                r#""closedItem":false,"hasVideo":false,"type":"/thing","advert":{{"id":{i},"fullName":"iPhone"}},"#,
                r#"{iva}{images},"coords":{{"lat":45.0,"lng":39.0,"address_user":"Краснодар","zoom":14}}}}"#
            ),
            49_999 - i,
            40_000 + i,
            (40_000 + i),
            i % 4,
            i % 4,
            i % 6 == 0,
            id = id_field,
            iva = iva,
            images = images,
            i = i,
        ));
        if i + 1 < n {
            items.push(',');
        }
    }
    format!(
        r#"{{"result":{{"catalog":{{"items":[{items}],"total":{n},"count":{n},"more":false,"totalViews":0}},"context":{{"referer":"/all/telefony"}}}}}}"#
    )
}

/// Записать файл с завершающим переводом строки.
fn write(dir: &Path, name: &str, body: &str) {
    std::fs::write(dir.join(name), format!("{body}\n")).unwrap();
}
