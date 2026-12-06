//! Экстрактор `v2_html`: порт `find_json_on_page` из `parser_cls.py`.
//!
//! Авито отдаёт состояние страницы в `<script type="mime/invalid"
//! data-mfe-state="true">` (HTML-эскейпы внутри). JS object → JSON через
//! `find_items_node`, дальше та же нормализация в [`super::v1_json`].

use super::v1_json::V1JsonExtractor;
use super::{ExtractError, Extractor, ExtractorKind};
use crate::dto::Listing;
use crate::providers::FetchedPage;
use sonic_rs::JsonValueTrait;

/// Минимальная длина HTML для разбора (пустая страница — не страница).
const MIN_HTML_LEN: usize = 64;

/// CSS-подобный парсер `<script type="..." data-mfe-state="true">`.
///
/// Оригинал строит DOM через `scraper`; `tl` делает то же самое, но
/// SIMD-парсингом и без полного DOM-дерева — ищем только нужный тег
/// селектором `script[type][data-mfe-state]` (без `sandbox`: такие теги
/// в браузере не исполняются и не несут состояние).
fn find_state_script(html: &str) -> Option<String> {
    let dom = tl::parse(html, tl::ParserOptions::default()).ok()?;
    let parser = dom.parser();
    let handle = dom
        .query_selector("script[type][data-mfe-state]")?
        .find(|node| {
            node.get(parser).is_some_and(|node| {
                node.as_tag().is_some_and(|tag| {
                    let attrs = tag.attributes();
                    attrs.get("type").flatten().is_some_and(|v| {
                        String::from_utf8_lossy(v.as_bytes()).contains("mime/invalid")
                    }) && attrs.get("sandbox").flatten().is_none()
                })
            })
        })?;
    let tag = handle.get(parser)?.as_tag()?;
    let body = tag.inner_text(parser);
    (!body.trim().is_empty()).then(|| body.into_owned())
}

/// HTML-unescape (порт `html.unescape` из оригинального BS4-пути).
fn html_unescape(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        // Look ahead for ';' within 10 chars without consuming the real iterator.
        let mut lookahead = chars.clone();
        let mut entity = String::new();
        let mut found_semi = false;
        for _ in 0..10 {
            match lookahead.next() {
                Some(';') => {
                    found_semi = true;
                    break;
                }
                Some(ch) => entity.push(ch),
                None => break,
            }
        }
        if !found_semi {
            out.push('&');
            continue;
        }
        let decoded = match entity.as_str() {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{00a0}'),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                for _ in 0..entity.len() {
                    chars.next();
                }
                chars.next(); // consume ';'
            }
            None => out.push('&'),
        }
    }
    out
}

/// Декодировать один JS-строковый литерал (escapes внутри `<script>`).
fn decode_js_string(raw: &str) -> Option<String> {
    // Обрабатываем \\ -> \, \" -> ", \/ -> /, \n \t \uXXXX
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            '/' => out.push('/'),
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                let n = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// Порт `_extract_api_catalog`: вытащить из HTML JSON-состояние и найти
/// `result.catalog.items` → `Vec<Listing>` через `v1_json`.
pub fn extract_state(html: &str) -> Result<Vec<Listing>, ExtractError> {
    if html.len() < MIN_HTML_LEN {
        return Err(ExtractError::NoJson);
    }
    let script = match find_state_script(html) {
        Some(s) => s,
        None => return Err(ExtractError::NoJson),
    };
    let unescaped = html_unescape(&script);
    let value: sonic_rs::Value = sonic_rs::from_str(unescaped.trim())
        .map_err(|e| ExtractError::MalformedJson(e.to_string()))?;
    let origin = "<script data-mfe-state>";
    // Оригинал: data.get("i18n", {}).get("hasMessages") →
    // data.get("loaderData", {}).get("data", {})
    if !JsonValueTrait::pointer(&value, &sonic_rs::pointer!["i18n", "hasMessages"])
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err(ExtractError::NoItems {
            origin: "i18n.hasMessages=false".to_owned(),
        });
    }
    let state = match JsonValueTrait::pointer(&value, &sonic_rs::pointer!["loaderData", "data"]) {
        Some(s) => s,
        None => {
            return Err(ExtractError::NoItems {
                origin: origin.to_owned(),
            })
        }
    };
    match super::find_items_node(state) {
        Some(items) => V1JsonExtractor
            .extract_items(items)
            .map_err(|_| ExtractError::NoItems {
                origin: origin.to_owned(),
            }),
        None => Err(ExtractError::NoItems {
            origin: origin.to_owned(),
        }),
    }
}

/// Экстрактор HTML-состояния.
#[derive(Debug, Clone, Copy, Default)]
pub struct V2HtmlExtractor;

impl Extractor for V2HtmlExtractor {
    fn kind(&self) -> ExtractorKind {
        ExtractorKind::V2Html
    }
    fn extract(&self, page: &FetchedPage) -> Result<Vec<Listing>, ExtractError> {
        if let Some(body) = page.json() {
            if let Some(text) = body.as_str() {
                if let Ok(listings) = extract_state(text) {
                    return Ok(listings);
                }
            }
        }
        let html = String::from_utf8_lossy(&page.raw_body);
        extract_state(&html)
    }
}

impl V2HtmlExtractor {
    /// Декодировать JS-строку (публично для тестов/диагностики).
    ///
    /// ADR-18 group 2: сохранено как публичная поверхность библиотеки —
    /// внешний потребитель может декодировать литералы без запуска
    /// полного `state()`.
    #[must_use]
    pub fn decode_string(raw: &str) -> Option<String> {
        decode_js_string(raw)
    }
    /// Извлечь JSON-состояние из HTML (публично для тестов).
    ///
    /// # Errors
    /// Нет скрипта / скрипт без `hasMessages` / битый JSON.
    pub fn state(html: &str) -> Result<sonic_rs::Value, ExtractError> {
        let script = find_state_script(html).ok_or(ExtractError::NoJson)?;
        let unescaped = html_unescape(&script);
        sonic_rs::from_str(unescaped.trim()).map_err(|e| ExtractError::MalformedJson(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR-18 group 2: `decode_string` сохраняется как публичный хелпер
    /// библиотеки. Тест фиксирует и доступность наружу, и поведение.
    #[test]
    fn decode_string_is_public_and_decodes_escapes() {
        let raw = r#"line\nnext\"quoted\"slash\/"#;
        let decoded = V2HtmlExtractor::decode_string(raw).expect("decodes");
        assert_eq!(decoded, "line\nnext\"quoted\"slash/");
    }

    /// Висячий обратный слеш в конце — единственный `None` пути декодирования
    /// (`chars.next()` после `\` не находит символ), плюс битый `\uXXXX`.
    #[test]
    fn decode_string_rejects_unterminated() {
        assert_eq!(V2HtmlExtractor::decode_string("trailing\\"), None);
        assert_eq!(V2HtmlExtractor::decode_string("bad \\uZZZZ hex"), None);
    }

    #[test]
    fn finds_state_script_tag() {
        let html = r#"<html><body>
            <script type="mime/invalid" data-mfe-state="true">{"a":1}</script>
            <script>var x = 2;</script>
        </body></html>"#;
        assert_eq!(find_state_script(html).as_deref(), Some("{\"a\":1}"));
    }

    /// `inner_text` тега `<script>` должен вернуть сырой текст: Avito кладёт
    /// туда JSON с `\u0022`, `\u003c` (escaped `<`), а реальные `<`, `&` —
    /// HTML-entities, которые обязаны выжить до `html_unescape`.
    #[test]
    fn state_script_keeps_entities_and_escapes_verbatim() {
        let html = r#"<html><body>
            <script type="mime/invalid" data-mfe-state="true">
                {"loaderData": {"data": {"i18n": {"hasMessages": true},
                 "note": "a &amp; b \u003c script \u003e/script \u003e"}}}
            </script>
        </body></html>"#;
        let script = find_state_script(html).expect("state script");
        // entities не должны быть декодированы tl, иначе `&amp;` сломает JSON
        assert!(script.contains("a &amp; b"), "entity preserved: {script}");
        // JS-escapes тоже нужны como есть — `\u003c` остаётся escape-последовательностью
        assert!(script.contains("\\u003c"), "js escape preserved: {script}");
        // и декодирование даёт валидный JSON
        let value: sonic_rs::Value =
            sonic_rs::from_str(html_unescape(&script).trim()).expect("valid json");
        assert_eq!(
            JsonValueTrait::pointer(
                &value,
                &sonic_rs::pointer!["loaderData", "data", "i18n", "hasMessages"]
            )
            .and_then(|v| v.as_bool()),
            Some(true)
        );
    }
    #[test]
    fn skips_plain_scripts_and_sandbox_tag() {
        let plain = r#"<script>var x = 2;</script>"#;
        assert!(find_state_script(plain).is_none());
        // mime-тип есть, но data-mfe-state отсутствует
        let no_state = r#"<script type="mime/invalid">{"a":1}</script>"#;
        assert!(find_state_script(no_state).is_none());
        // пустой скрипт состояния → нет
        let empty = r#"<script type="mime/invalid" data-mfe-state="true"></script>"#;
        assert!(find_state_script(empty).is_none());
    }
    #[test]
    fn unescapes_html_entities() {
        assert_eq!(
            html_unescape("a&amp;b &lt;c&gt; &quot;d&quot;"),
            "a&b <c> \"d\""
        );
        assert_eq!(html_unescape("&#72;ello &#x69;"), "Hello i");
        assert_eq!(html_unescape("plain"), "plain");
        assert_eq!(html_unescape("bad &unk; entity"), "bad &unk; entity");
    }
    #[test]
    fn decodes_js_escapes() {
        assert_eq!(decode_js_string("a\\nb").as_deref(), Some("a\nb"));
        assert_eq!(decode_js_string("\\u0041b").as_deref(), Some("Ab"));
        assert_eq!(decode_js_string("a\\\"b").as_deref(), Some("a\"b"));
    }
    #[test]
    fn requires_has_messages_flag() {
        let html = r#"<script type="mime/invalid" data-mfe-state="true">{"i18n":{"hasMessages":false}}</script>"#;
        assert!(matches!(
            extract_state(html),
            Err(ExtractError::NoItems { .. })
        ));
    }
    #[test]
    fn extracts_items_through_state_node() {
        let state = serde_json::json!({
            "i18n": {"hasMessages": true},
            "loaderData": {"data": {"catalog": {"items": [
                {"id": 123, "title": "x", "urlPath": "/i/x",
                 "priceDetailed": {"value": 100}}
            ]}}}
        });
        let html = format!(
            "<script type=\"mime/invalid\" data-mfe-state=\"true\">{}</script>",
            sonic_rs::to_string(&state).unwrap()
        );
        let ads = extract_state(&html).expect("extract");
        assert_eq!(ads.len(), 1);
        assert_eq!(ads[0].id, "123");
        assert_eq!(ads[0].price, Some(100));
    }
}
