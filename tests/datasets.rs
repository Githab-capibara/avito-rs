//! Golden-эвалы поверх файлов `evals/datasets/v1/*.json`.
//!
//! Наборы — «замороженные» входы/выходы оригинального `parser_avito`:
//! валидный ответ mobile API со всеми полями, которые реально используются.

use std::path::Path;

use avito_rs::extractors::{active, ExtractError, ExtractorKind};
use avito_rs::providers::FetchedPage;

/// Прочитать JSON-датасет и обернуть в `FetchedPage`.
fn load(name: &str) -> FetchedPage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("evals/datasets/v1")
        .join(name);
    let raw =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    FetchedPage::from_bytes("https://www.avito.ru/all/telefony", raw.into_bytes())
}

#[tokio::test]
async fn dataset_catalog_two_ads_matches_expected() {
    let expected: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/datasets/v1/expected_listings.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let page = load("catalog_two_ads.json");
    let ads = active(ExtractorKind::V1Json)
        .extract(&page)
        .expect("catalog must extract");
    let got: Vec<serde_json::Value> = ads
        .iter()
        .map(|a| serde_json::json!({ "id": a.id, "price": a.price, "title": a.title }))
        .collect();
    assert_eq!(
        serde_json::json!(&got),
        expected,
        "golden listing set drifted"
    );
}

#[tokio::test]
async fn dataset_price_drop_is_single_fresh_ad() {
    let page = load("catalog_price_drop.json");
    let ads = active(ExtractorKind::V1Json).extract(&page).unwrap();
    assert_eq!(ads.len(), 1);
    assert_eq!(
        ads[0].id, "5050505050",
        "price drop keeps the cheap listing"
    );
    assert_eq!(ads[0].price, Some(49_999));
}

#[test]
fn dataset_unknown_shape_fails_typed() {
    // Датасет с неожиданной формой (нет items) — ошибка формы NoItems.
    let bad = r#"{"unexpected": {"nested": true}}"#;
    let page = FetchedPage::from_bytes("fixture", bad.as_bytes().to_vec());
    assert!(matches!(
        active(ExtractorKind::V1Json).extract(&page),
        Err(ExtractError::NoItems { .. })
    ));
}

/// Большой каталог (~80 КБ, 50 элементов, 48 валидных): golden-сверка
/// id/price/title/is_promotion — регрессия typed-пара (ADR-12) на реальном
/// размере страницы и на деградированных случаях (id null/dict, images с
/// числом, iva без DateInfoStep).
#[tokio::test]
async fn dataset_large_50_matches_expected() {
    let expected: Vec<serde_json::Value> = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/datasets/v1/expected_large_50.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let expected = serde_json::json!(&expected);
    let page = load("catalog_large_50.json");
    let ads = active(ExtractorKind::V1Json)
        .extract(&page)
        .expect("large catalog must extract");
    let got: Vec<serde_json::Value> = ads
        .iter()
        .map(|a| {
            serde_json::json!({
                "id": a.id,
                "price": a.price,
                "title": a.title,
                "is_promotion": a.is_promotion,
            })
        })
        .collect();
    assert_eq!(got.len(), 48, "два битых элемента (id null/dict) отброшены");
    assert_eq!(serde_json::json!(&got), expected, "golden drifted");

    // Деградации обработаны ровно как оригинал:
    // - numeric id → строка ("900000001");
    // - `images` с нестроковым значением → терпится (URL из строковых ключей);
    // - promoted = каждый 7-й с нуля.
    assert_eq!(ads[1].id, "900000001", "numeric id normalized");
    assert!(
        ads[5].first_image_url.as_deref() == Some("https://img.test/x_5.jpg"),
        "loose images tolerate non-string values: {:?}",
        ads[5].first_image_url
    );
    assert!(ads[0].is_promotion, "первый элемент продвигаемый");
    assert!(!ads[1].is_promotion, "второй — нет");
    assert!(ads[0].coords.is_some(), "coords preserved as Value");
}
