//! Экстрактор `v1_json`: порт моделей `models.py` (154 поля `Item`)
//! и функций `_extract_api_catalog`, `_clean_null_ads`,
//! `_add_seller_to_ads`, `_add_promotion_to_ads` из `parser_cls.py`.
//!
//! Отличие от оригинала: валидация «всё или ничего» заменена на независимую
//! обработку каждой необязательной ветки, поэтому один сломанный элемент
//! не теряет весь каталог (в оригинале `ValidationError` ронял страницу в `continue`).

use serde::Deserialize;
use sonic_rs::{JsonContainerTrait, JsonValueTrait};

use super::{ExtractError, Extractor, ExtractorKind};
use crate::dto::Listing;
use crate::providers::FetchedPage;

/// Корневой узел каталога (`ItemsResponse`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ItemsResponse {
    #[serde(default)]
    pub items: Vec<Item>,
}

/// Узел-обёртка каталога. Оригинал отдаёт каталог в одном из четырёх мест
/// (точный порт `find_items_node`: catalog → result.catalog → result → корень).
/// Typed-эквиват ADR-12: те же кандидаты, но без парсинга ответа дважды.
#[derive(Debug, Default, Deserialize)]
struct PageNode {
    #[serde(default)]
    items: Option<Vec<Item>>,
    #[serde(default)]
    catalog: Option<CatalogNode>,
    #[serde(default)]
    result: Option<ResultNode>,
}

/// Узел `catalog` обёртки.
#[derive(Debug, Default, Deserialize)]
struct CatalogNode {
    #[serde(default)]
    items: Option<Vec<Item>>,
}

/// Узел `result` обёртки (сам может содержать `items` и вложенный `catalog`).
#[derive(Debug, Default, Deserialize)]
struct ResultNode {
    #[serde(default)]
    items: Option<Vec<Item>>,
    #[serde(default)]
    catalog: Option<CatalogNode>,
}

/// Первый кандидат с массивом `items` — в том же порядке, что `find_items_node`.
fn first_items(page: &PageNode) -> Option<&[Item]> {
    [
        page.catalog.as_ref().and_then(|c| c.items.as_deref()),
        page.result
            .as_ref()
            .and_then(|r| r.catalog.as_ref())
            .and_then(|c| c.items.as_deref()),
        page.result.as_ref().and_then(|r| r.items.as_deref()),
        page.items.as_deref(),
    ]
    .into_iter()
    .flatten()
    .next()
}

/// Элемент каталога. Используемые поля; остальное оригинальной 154-полевой
/// схемы игнорируется — serde не требует исчерпывающего набора ключей.
///
/// API (и оригинальный `parser_avito`) отдаёт ключи в camelCase — фактический
/// ответ выше сериализуется в `urlPath`, `priceDetailed`, `sortTimeStamp`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// В оригинале `int | dict | None` — нормализуем в строку.
    #[serde(default)]
    pub id: Option<sonic_rs::Value>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub url_path: Option<String>,
    #[serde(default)]
    pub sort_time_stamp: Option<i64>,
    #[serde(default)]
    pub price_detailed: Option<PriceDetailed>,
    #[serde(default)]
    pub normalized_price: Option<String>,
    #[serde(default)]
    pub is_reserved: Option<bool>,
    /// Продвижение (`iva.DateInfoStep[].payload.vas[].title`); типизировано по ADR-12.
    #[serde(default)]
    pub iva: Option<Iva>,
    #[serde(default)]
    pub geo: Option<Geo>,
    #[serde(default)]
    pub seller_id: Option<String>,
    #[serde(default)]
    pub images: Option<sonic_rs::Value>,
    /// `coords` (lat/lng/address_user) как в оригинале.
    #[serde(default)]
    pub coords: Option<sonic_rs::Value>,
}

/// `iva` объявления — порт `_add_promotion_to_ads` (`iva.DateInfoStep[]`).
///
/// Типизирован по ADR-12: `sonic_rs::Value` для этого поля строит полное
/// дерево объектов на каждый элемент каталога — самая дорогая часть
/// Value-десериализации горячего пути. Ключ `DateInfoStep` — с заглавной,
/// поэтому `rename` явный (не `rename_all`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Iva {
    #[serde(default, rename = "DateInfoStep")]
    pub date_info_step: Vec<IvaStep>,
}

/// Шаг `DateInfoStep` (несёт `payload.vas`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct IvaStep {
    #[serde(default)]
    pub payload: Option<IvaPayload>,
}

/// Полезная нагрузка шага.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct IvaPayload {
    #[serde(default)]
    pub vas: Option<Vec<Vas>>,
}

/// Услуга продвижения; `title == "Продвинуто"` — признак промо.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Vas {
    #[serde(default)]
    pub title: Option<String>,
}

/// `PriceDetailed` из оригинала.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceDetailed {
    #[serde(default)]
    pub value: Option<u64>,
    #[serde(default)]
    pub string: Option<String>,
}

/// `Geo` из оригинала.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Geo {
    #[serde(default)]
    pub formatted_address: Option<String>,
}

/// Экстрактор JSON-каталога.
#[derive(Debug, Clone, Copy, Default)]
pub struct V1JsonExtractor;

/// Достать число из строки вида `"5 500 ₽"` (цифры, пробелы игнорируются).
fn parse_price_text(s: &str) -> Option<u64> {
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok()
}

impl V1JsonExtractor {
    /// Нормализовать `id` (`int | dict | None`) в строку.
    fn normalize_id(v: &sonic_rs::Value) -> Option<String> {
        use sonic_rs::JsonType::*;
        match v.get_type() {
            Null => None,
            String => {
                let s = v.as_str()?;
                (!s.is_empty()).then(|| s.to_owned())
            }
            Number => Some(v.as_number()?.to_string()),
            Boolean if v.as_bool() == Some(true) => Some("true".to_owned()),
            _ => None,
        }
    }

    /// Порт `_clean_null_ads`: отбросить объявления без id.
    fn is_valid(item: &Item) -> bool {
        item.id.as_ref().and_then(Self::normalize_id).is_some()
    }

    /// Порт `_extract_seller_slug`: `/brands/<slug>` в любом тексте поля.
    fn extract_seller_slug(raw: &str) -> Option<String> {
        let marker = "/brands/";
        let start = raw.find(marker)? + marker.len();
        let rest = &raw[start..];
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let slug = &rest[..end];
        (!slug.is_empty()).then(|| slug.to_owned())
    }

    /// Порт `_add_promotion_to_ads`: `iva.DateInfoStep[].payload.vas[].title == "Продвинуто"`.
    ///
    /// ADR-12: вместо обхода `sonic_rs::Value` (построение дерева на каждый
    /// элемент) — плоский обход типизированной структуры, без аллокаций.
    fn is_promoted(iva: &Iva) -> bool {
        iva.date_info_step
            .iter()
            .filter_map(|step| step.payload.as_ref())
            .flat_map(|payload| payload.vas.iter().flatten())
            .any(|vas| vas.title.as_deref() == Some("Продвинуто"))
    }

    /// Все URL изображений (для колонки XLSX «Изображения»).
    #[must_use]
    pub fn all_images(images: &sonic_rs::Value) -> Vec<String> {
        images
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        // Оригинал кладёт одну пару `<ключ>: {..., "<key>Url": "…"}`;
                        // берём первое строковое значение любого ключа объекта.
                        entry
                            .as_object()?
                            .iter()
                            .map(|(_, v)| v)
                            .find_map(|v| v.as_str())
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Порт `Photo`: `images[*].<*Url>` → первый URL картинки.
    fn first_image(images: &sonic_rs::Value) -> Option<String> {
        let arr = images.as_array()?;
        for entry in arr {
            if let Some(obj) = entry.as_object() {
                if let Some((_k, v)) = obj.iter().next() {
                    if let Some(s) = v.as_str() {
                        if s.starts_with("http") {
                            return Some(s.to_owned());
                        }
                    }
                }
            }
        }
        None
    }

    /// Конвертировать узел `items` в список объявлений (общий вход для
    /// `v1_json` и `v2_html`, оба парсят один и тот же каталог).
    ///
    /// # Errors
    /// Узел не десериализуется в `ItemsResponse`.
    ///
    /// Примечание по реализации: вход — готовый `sonic_rs::Value`, а
    /// `sonic_rs::from_value` не умеет десериализовать `sonic_rs::Value` в
    /// поле структуры («invalid type: newtype struct»), поэтому идём через
    /// строку. Для `v1_json` этот путь теперь — только fallback: основной
    /// вход [`Self::extract`] парсит страницу типизированно одним проходом
    /// (ADR-12), а round-trip остаётся здесь для `v2_html`, которому нужен
    /// `Value` ради `i18n.hasMessages`/`loaderData.data`.
    pub fn extract_items(&self, node: &sonic_rs::Value) -> Result<Vec<Listing>, String> {
        let parsed: ItemsResponse =
            sonic_rs::from_str(&sonic_rs::to_string(node).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        Ok(parsed
            .items
            .into_iter()
            .filter(Self::is_valid)
            .filter_map(|item| Self::to_listing(&item))
            .collect())
    }

    /// Конвертировать `Item` в `Listing` (по ссылке — вызывающий остаётся
    /// владельцем элемента, напр. при итерации по распарсенной странице).
    fn to_listing(item: &Item) -> Option<Listing> {
        let normalized_price = item.normalized_price.as_deref().and_then(parse_price_text);
        let id = item.id.as_ref().and_then(Self::normalize_id)?;
        let iva = item.iva.as_ref();
        let seller_from_slug = item
            .seller_id
            .as_ref()
            .map(|s| Self::extract_seller_slug(s).unwrap_or_else(|| s.clone()));
        Some(Listing {
            id,
            title: item.title.clone(),
            description: item.description.clone(),
            price: item
                .price_detailed
                .as_ref()
                .and_then(|p| p.value)
                .or(normalized_price),
            url_path: item.url_path.clone(),
            sort_time_stamp: item.sort_time_stamp,
            seller_id: seller_from_slug
                .or_else(|| item.seller_id.clone().filter(|s| !s.is_empty())),
            formatted_address: item.geo.as_ref().and_then(|g| g.formatted_address.clone()),
            is_reserved: item.is_reserved.unwrap_or(false),
            is_promotion: iva.is_some_and(Self::is_promoted),
            total_views: None,
            today_views: None,
            first_image_url: item.images.as_ref().and_then(Self::first_image),
            images: item
                .images
                .as_ref()
                .map(Self::all_images)
                .unwrap_or_default(),
            coords: item.coords.clone(),
            phone: None,
        })
    }
}

impl Extractor for V1JsonExtractor {
    fn kind(&self) -> ExtractorKind {
        ExtractorKind::V1Json
    }

    fn extract(&self, page: &FetchedPage) -> Result<Vec<Listing>, ExtractError> {
        // ADR-12: один типизированный проход из сырых байт. Парсим страницу
        // сразу в структуру (включая обёртки оригинала) — без `to_string` +
        // повторного `from_str` (33–36 % горячего пути) и без eager-парса в fetch.
        //
        // Вход — `&[u8]`, не `&str`: замер показал, что `text()` (lossy-копия
        // 33 КБ) стоит ~34 мкс на страницу из 50 объявлений — треть парсинга.
        // `sonic_rs::from_slice` работает с байтами напрямую.
        match sonic_rs::from_slice::<PageNode>(&page.raw_body) {
            Ok(parsed) => match first_items(&parsed) {
                Some(items) => Ok(items
                    .iter()
                    .filter(|i| Self::is_valid(i))
                    .filter_map(Self::to_listing)
                    .collect()),
                None => Err(ExtractError::NoItems {
                    origin: page.url.clone(),
                }),
            },
            // Форма, которую typed-парс не принимает (например `items` — не
            // массив): прежний путь через `find_items_node`, как раньше.
            Err(_) => {
                let payload = page.json().ok_or(ExtractError::NoJson)?;
                let items_node =
                    super::find_items_node(payload).ok_or_else(|| ExtractError::NoItems {
                        origin: page.url.clone(),
                    })?;
                self.extract_items(items_node)
                    .map_err(ExtractError::MalformedJson)
            }
        }
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    #[test]
    fn extracts_all_images_and_coords() {
        let node = sonic_rs::json!({"items": [{
            "id": 7,
            "images": [
                {"140x105": "https://a/1.jpg", "640x480": "https://a/1big.jpg"},
                {"140x105": "https://a/2.jpg"}
            ],
            "coords": {"lat": 45.0, "lng": 39.0, "address_user": "Krasnodar"}
        }]});
        let out = V1JsonExtractor.extract_items(&node).expect("items");
        assert_eq!(out.len(), 1);
        // первый URL из каждого объявления-объекта (порядок значений ObjectValues)
        assert_eq!(out[0].images.len(), 2);
        assert_eq!(out[0].coords.as_ref().unwrap()["address_user"], "Krasnodar");
        assert!(out[0].first_image_url.is_some());
    }

    #[test]
    fn priced_via_normalized_price_when_value_absent() {
        let node = sonic_rs::json!({"items": [{
            "id": "abc", "normalizedPrice": "5 500 ₽"
        }]});
        let out = V1JsonExtractor.extract_items(&node).expect("items");
        assert_eq!(out[0].price, Some(5500));
        assert_eq!(out[0].id, "abc");
    }

    #[test]
    fn promotion_detected_from_iva_steps() {
        let node = sonic_rs::json!({"items": [{
            "id": 1,
            "iva": {"DateInfoStep": [{"payload": {"vas": [
                {"title": "Продвинуто"}
            ]}}]}
        }]});
        let out = V1JsonExtractor.extract_items(&node).expect("items");
        assert!(out[0].is_promotion);
    }

    #[test]
    fn seller_slug_from_brands_path() {
        assert_eq!(
            V1JsonExtractor::extract_seller_slug("https://x/brands/foo-bar/baz"),
            Some("foo-bar".to_owned())
        );
        assert_eq!(
            V1JsonExtractor::extract_seller_slug("/brands/a?x=1"),
            Some("a".to_owned())
        );
        assert_eq!(V1JsonExtractor::extract_seller_slug("/brands/"), None);
    }
    /// Обёртка страницы в `FetchedPage` (typed-путь, без eager-парса).
    fn page(raw: &str) -> crate::providers::FetchedPage {
        crate::providers::FetchedPage::from_bytes("http://x", raw.as_bytes().to_vec())
    }

    /// Четыре обёртки оригинала (порт `find_items_node`) — все дают каталог.
    #[test]
    fn typed_extract_handles_all_four_wrappers() {
        for raw in [
            r#"{"catalog":{"items":[{"id":1,"title":"a"}]}}"#,
            r#"{"result":{"catalog":{"items":[{"id":1,"title":"a"}]}}}"#,
            r#"{"result":{"items":[{"id":1,"title":"a"}]}}"#,
            r#"{"items":[{"id":1,"title":"a"}]}"#,
        ] {
            let ads = V1JsonExtractor.extract(&page(raw)).expect(raw);
            assert_eq!(ads.len(), 1, "one ad from {raw}");
            assert_eq!(ads[0].id, "1");
            assert_eq!(ads[0].title.as_deref(), Some("a"));
        }
    }

    /// Приоритет кандидатов как у `find_items_node`: catalog → result.catalog →
    /// result → корень. Первый с массивом `items` побеждает.
    #[test]
    fn typed_extract_prefers_catalog_then_result_catalog() {
        let both = r#"{"catalog":{"items":[{"id":1}]},"result":{"catalog":{"items":[{"id":2}]}}}"#;
        let ads = V1JsonExtractor.extract(&page(both)).unwrap();
        assert_eq!(ads[0].id, "1", "catalog wins over result.catalog");

        let nested = r#"{"result":{"catalog":{"items":[{"id":3}]},"items":[{"id":4}]}}"#;
        let ads = V1JsonExtractor.extract(&page(nested)).unwrap();
        assert_eq!(ads[0].id, "3", "result.catalog wins over result.items");

        let root = r#"{"result":{"other":1},"items":[{"id":5}]}"#;
        let ads = V1JsonExtractor.extract(&page(root)).unwrap();
        assert_eq!(ads[0].id, "5", "root items as last candidate");
    }

    /// `items` не массив — typed-парс отвергает форму, срабатывает fallback
    /// на `find_items_node`: кандидат отфильтрован → `NoItems`.
    #[test]
    fn typed_extract_falls_back_on_wrong_items_type() {
        let err = V1JsonExtractor
            .extract(&page(
                r#"{"items":"not-an-array","result":{"items":"nope"}}"#,
            ))
            .unwrap_err();
        assert!(matches!(err, ExtractError::NoItems { .. }), "got {err:?}");
        // Страница без items вообще — тоже NoItems, но уже из typed-ветки.
        let err = V1JsonExtractor
            .extract(&page(r#"{"result":{"somethingElse":true}}"#))
            .unwrap_err();
        assert!(matches!(err, ExtractError::NoItems { .. }), "got {err:?}");
        // Не-JSON тело → NoJson (как и до ADR-12).
        let err = V1JsonExtractor
            .extract(&page("<html>captcha</html>"))
            .unwrap_err();
        assert!(matches!(err, ExtractError::NoJson), "got {err:?}");
    }

    /// Пустой `items` — не ошибка, пустой список (как и было).
    #[test]
    fn typed_extract_empty_items_is_empty_vec() {
        let ads = V1JsonExtractor.extract(&page(r#"{"items": []}"#)).unwrap();
        assert!(ads.is_empty());
    }

    /// Ленивый `json()`: парсит по требованию и кэширует результат.
    #[test]
    fn fetched_page_json_is_lazy_and_cached() {
        let p = page(r#"{"result":{"catalog":{"items":[{"id":1,"title":"x"}]}}}"#);
        assert!(p.json().is_some(), "json parses on demand");
        let first = std::ptr::from_ref(p.json().unwrap());
        let second = std::ptr::from_ref(p.json().unwrap());
        assert_eq!(first, second, "json parses once and caches");
        let html =
            crate::providers::FetchedPage::from_bytes("http://x", b"<html>x</html>".to_vec());
        assert!(html.json().is_none(), "non-json body -> None");
    }
}
