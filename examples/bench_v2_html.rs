//! Бенч HTML-fallback экстрактора (`v2_html`, Фаза 5 — «профилировать»).
//!
//! Запуск: `cargo run --release --features html-fallback --example bench_v2_html`
//!
//! Модель «как в бою»: страница Авито — реальный HTML-шелл (head/nav/подвал,
//! ~30 узлов) плюс `<script type="mime/invalid" data-mfe-state="true">` с
//! HTML-эскейпнутым JSON-состоянием на базе датасета `catalog_large_50.json`.
//!
//! Итоги замера 20.11.2026 (этот ПК, release, `taskset -c 2,3`, минимум из
//! 5 прогонов; датасет `catalog_large_50` даёт 48 валидных из 50 — так и
//! задумано деградациями):
//!
//! | страница | `state` (DOM tl + unescape + parse) | полный `extract` |
//! |---|---|---|
//! | 2 объявл. / 3 КБ HTML | 287 мкс | 361 мкс |
//! | 50 объявл. / 47 КБ HTML | 3.48 мс | 6.50 мс |
//!
//! Разбор: путь фолбэка на ~50× дороже мобильного JSON (~140 мкс на те же
//! 50 объявлений), и доминирует в нём `tl::parse` — фиксированные ~290 мкс на
//! любую страницу + ~65 мкс/КБ (state = DOM + parse, из полного пути
//! остальное — `find_items_node` + `extract_items` по loose-`Value`).
//! Вывод Фазы 5: горячим этот путь не является (это фолбэк при блокировке
//! API), поэтому `tl` оставлен как есть — ручной байт-скан `<script
//! data-mfe-state>` дал бы выигрыш только в этом fallback'е ценой расхождения
//! с настоящим HTML-парсером (тесты отлавливают `sandbox`, entities,
//! JS-escapes). Зафиксировано как профиль, регрессией не считается.

#[cfg(feature = "html-fallback")]
use std::time::Instant;

#[cfg(feature = "html-fallback")]
use avito_rs::extractors::{active, ExtractError, ExtractorKind};
#[cfg(feature = "html-fallback")]
use avito_rs::providers::FetchedPage;
#[cfg(feature = "html-fallback")]
use sonic_rs::JsonValueTrait;

/// Страница в форме ответа Авито: шелл + script с состоянием.
///
/// Формат состояния — как в юнит-тестах `v2_html` (и как отдаёт Авито):
/// `i18n.hasMessages` + `loaderData.data.catalog.items`, спецсимволы внутри
/// строк обёрнуты в HTML-entities (их потом снимает `html_unescape`).
#[cfg(feature = "html-fallback")]
fn page_with_state(items_json: &str) -> String {
    let state = format!(
        r#"{{"i18n":{{"hasMessages":true}},"loaderData":{{"data":{{"catalog":{{"items":{items_json}}}}}}}}}"#
    );
    let script = escape_json(&state);
    let mut nav = String::new();
    for i in 0..30 {
        nav.push_str(&format!(
            r#"<div class="item-{i}"><a href="/all/telefony?p={i}">Стр. {i}</a></div>"#
        ));
    }
    format!(
        r#"<!DOCTYPE html><html lang="ru"><head><meta charset="utf-8">
<title>Авито — телефоны</title><link rel="stylesheet" href="/s.css"></head>
<body><header><nav>{nav}</nav></header><main id="app">
<div data-marker="catalog" class="js-catalog_1290568">
<script type="mime/invalid" data-mfe-state="true">
{script}
</script>
</div></main><footer>© 2026</footer></body></html>"#
    )
}

/// HTML-entities: реальные `<`, `&` внутри `<script>` обязаны выжить в
/// закодированном виде — их снимает `html_unescape` (порт `html.unescape`).
#[cfg(feature = "html-fallback")]
fn escape_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        match c {
            '&' => {
                out.push('&');
                out.push_str("amp;");
            }
            '<' => {
                out.push('&');
                out.push_str("lt;");
            }
            other => out.push(other),
        }
    }
    out
}

/// Вытащить массив `items` из мобильного JSON-датасета (как есть).
#[cfg(feature = "html-fallback")]
fn items_of(path: &std::path::Path) -> String {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let value: sonic_rs::Value = sonic_rs::from_str(&raw).expect("dataset json");
    // Датсеты двух форм: mobile API (`result.catalog.items`) и плоский `items`.
    let node = value
        .pointer(["result", "catalog", "items"])
        .or_else(|| value.get("items"))
        .unwrap_or(&value);
    sonic_rs::to_string(node).expect("items json")
}

/// Замер минимума из 5 прогонов; `note` — единицы последнего результата.
#[cfg(feature = "html-fallback")]
fn bench(label: &str, iters: usize, note: &str, mut f: impl FnMut() -> Option<usize>) {
    f();
    let mut best = std::time::Duration::MAX;
    let mut acc = 0usize;
    for _ in 0..5 {
        let start = Instant::now();
        let mut n = 0;
        for _ in 0..iters {
            n = f().unwrap_or(0);
        }
        best = best.min(start.elapsed());
        acc = n;
    }
    println!("{label:<52} {best:>12?} / op ({acc} {note})");
}

fn main() {
    #[cfg(not(feature = "html-fallback"))]
    println!("запускать с --features html-fallback");
    #[cfg(feature = "html-fallback")]
    {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("evals/datasets/v1");
        for name in ["catalog_two_ads.json", "catalog_large_50.json"] {
            let items = items_of(&dir.join(name));
            let html = page_with_state(&items);
            let kb = html.len() / 1024;
            let page =
                FetchedPage::from_bytes("https://www.avito.ru/all/telefony", html.into_bytes());
            println!("=== v2_html: {name} ({kb} КБ страницы) ===");
            bench(
                "state: DOM tl + unescape + parse JSON",
                20,
                "байт состояния",
                || {
                    avito_rs::extractors::v2_html::V2HtmlExtractor::state(&page.text())
                        .ok()
                        .map(|v| sonic_rs::to_string(&v).unwrap().len())
                },
            );
            bench("extract_state → Listing'и", 20, "объявл.", || match active(
                ExtractorKind::V2Html,
            )
            .extract(&page)
            {
                Ok(listings) => Some(listings.len()),
                Err(e) => {
                    eprintln!("  ошибка: {e:?}");
                    if matches!(e, ExtractError::NoJson) {
                        None
                    } else {
                        Some(0)
                    }
                }
            });
        }
    }
}
