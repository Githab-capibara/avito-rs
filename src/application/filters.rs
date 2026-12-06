//! Конвейер фильтров — порт `filters/ads_filter.py` (9 фильтров).
//!
//! Каждый фильтр — предикат над одним объявлением; порядок в оригинале
//! (цена → чёрные слова → белые слова → адрес → продавец → возраст → бронь →
//! продвижение) сохранён, но выполнения терминируют на первом непроходе —
//! то есть один проход вместо восьми (ADR-17). Все фильтры — чистые
//! проверки полей объявления, ни один не меняет поля, поэтому один проход
//! даёт тот же набор, что и цепочка (тест `single_pass_matches_chain`).

use crate::dto::{FilterCfg, Listing};

/// Пробег по всем фильтрам (порядок как в оригинальном `AdsFilter.apply`).
///
/// Цепочка: цена → чёрные слова → белые слова → адрес → продавец → возраст →
/// бронь → продвижение. Подготовленные условия (нормализованные слова, лимиты)
/// строятся один раз на вызов — пустой конфиг даёт почти нулевую работу.
#[must_use]
pub fn apply(cfg: &FilterCfg, ads: Vec<Listing>) -> Vec<Listing> {
    let prepared = Prepared::from_cfg(cfg);
    let now_ms = now_millis();
    ads.into_iter()
        .filter(|ad| {
            // `search_text()` (title+description в lowercase) — самая дорогая
            // часть; строим не более одного раза на объявление и только при
            // реально настроенных словах.
            let mut text: Option<String> = None;
            prepared.passes(ad, now_ms, &mut text)
        })
        .collect()
}

/// Нормализованные условия фильтров (собираются один раз на `apply`).
struct Prepared {
    min_price: u64,
    max_price: u64,
    /// Чёрные слова (нижний регистр, без пустых) — `None` = фильтр выключен.
    black: Option<Vec<String>>,
    /// Белые слова (нижний регистр, без пустых) — `None` = фильтр выключен.
    white: Option<Vec<String>>,
    /// Адресная подстрока (нижний регистр) — `None` = фильтр выключен.
    region: Option<String>,
    /// Продавцы в ЧС (trim) — `None` = фильтр выключен.
    sellers: Option<Vec<String>>,
    /// Максимальный возраст в мс (`i128`) — `None` = фильтр выключен.
    max_age_ms: Option<i128>,
    ignore_reserved: bool,
    ignore_promotion: bool,
}

impl Prepared {
    /// Собрать условия; пустые списки слов/лимитов дают `None` (дёшево).
    fn from_cfg(cfg: &FilterCfg) -> Self {
        let max = cfg.max_price.filter(|m| *m > 0).unwrap_or(u64::MAX);
        Self {
            min_price: cfg.min_price,
            max_price: max,
            black: normalized_words(&cfg.keywords_black),
            white: normalized_words(&cfg.keywords_white),
            region: cfg
                .region
                .as_ref()
                .map(|g| g.trim().to_lowercase())
                .filter(|g| !g.is_empty()),
            sellers: trimmed_sellers(&cfg.sellers_blacklist),
            max_age_ms: (cfg.max_age_sec > 0).then(|| i128::from(cfg.max_age_sec) * 1000),
            ignore_reserved: cfg.ignore_reserved,
            ignore_promotion: cfg.ignore_promotion,
        }
    }

    /// Проверка всех фильтров одним проходом; `text` — кеш `search_text()`
    /// (заполняется при первом обращении словарей).
    fn passes(&self, ad: &Listing, now_ms: i128, text: &mut Option<String>) -> bool {
        // 1. Диапазон цен: `max = 0/None` → `+∞`; объявление без цены = 0.
        if self.min_price > 0 || self.max_price != u64::MAX {
            let value = ad.price.unwrap_or(0);
            if value < self.min_price || value > self.max_price {
                return false;
            }
        }
        // 2. Чёрные слова: убрать, если слово встречается в title+description.
        if let Some(words) = &self.black {
            let hay = text.get_or_insert_with(|| ad.search_text());
            if words.iter().any(|w| hay.contains(w.as_str())) {
                return false;
            }
        }
        // 3. Белые слова: оставить, только если хоть одно слово встречается.
        if let Some(words) = &self.white {
            let hay = text.get_or_insert_with(|| ad.search_text());
            if !words.iter().any(|w| hay.contains(w.as_str())) {
                return false;
            }
        }
        // 4. Адрес: подстрока в `geo.formattedAddress` (без учёта регистра).
        if let Some(geo) = &self.region {
            let hit = ad
                .formatted_address
                .as_deref()
                .is_some_and(|a| a.to_lowercase().contains(geo.as_str()));
            if !hit {
                return false;
            }
        }
        // 5. Чёрный список продавцов (точное сравнение; без sellerId — проход).
        if let Some(bad) = &self.sellers {
            if let Some(seller) = ad.seller_id.as_deref() {
                if bad.iter().any(|b| b == seller) {
                    return false;
                }
            }
        }
        // 6. Возраст: без метки времени — отбрасываем (как в оригинале).
        if let Some(max_age_ms) = self.max_age_ms {
            let Some(stamp) = ad.sort_time_stamp else {
                return false;
            };
            let age_ms = now_ms.saturating_sub(i128::from(stamp));
            if age_ms > max_age_ms {
                return false;
            }
        }
        // 7–8. Бронь и продвижение.
        if self.ignore_reserved && ad.is_reserved {
            return false;
        }
        if self.ignore_promotion && ad.is_promotion {
            return false;
        }
        true
    }
}

/// Слова фильтра: trim + lowercase, пустые отброшены (`None` = выключен).
fn normalized_words(words: &[String]) -> Option<Vec<String>> {
    if words.is_empty() {
        return None;
    }
    let out: Vec<String> = words
        .iter()
        .map(|w| w.trim().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    (!out.is_empty()).then_some(out)
}

/// Продавцы ЧС: trim, пустые отброшены (`None` = выключен).
fn trimmed_sellers(sellers: &[String]) -> Option<Vec<String>> {
    if sellers.is_empty() {
        return None;
    }
    let out: Vec<String> = sellers
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    (!out.is_empty()).then_some(out)
}

/// Текущее Unix-время в миллисекундах.
fn now_millis() -> i128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i128::from(d.as_secs()))
        .unwrap_or(0)
        * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ad(id: &str, title: &str, desc: &str, price: u64) -> Listing {
        Listing {
            id: id.to_owned(),
            title: Some(title.to_owned()),
            description: Some(desc.to_owned()),
            price: Some(price),
            ..Listing::default()
        }
    }

    fn now_ms() -> i128 {
        use std::time::{SystemTime, UNIX_EPOCH};
        i128::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
                .unwrap_or(0),
        )
    }

    #[test]
    fn empty_config_passes_everything() {
        let ads = vec![ad("1", "x", "y", 10)];
        assert_eq!(apply(&FilterCfg::allow_all(), ads).len(), 1);
    }

    #[test]
    fn blacklist_keyword_excludes() {
        let cfg = FilterCfg {
            keywords_black: vec!["бу".to_owned()],
            ..FilterCfg::allow_all()
        };
        let ads = vec![ad("1", "Бульдозер", "", 100), ad("2", "телефон", "", 100)];
        let out = apply(&cfg, ads);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "2");
        assert_eq!(out[0].price, Some(100));
    }

    #[test]
    fn whitelist_requires_match() {
        let cfg = FilterCfg {
            keywords_white: vec!["iphone".to_owned()],
            ..FilterCfg::allow_all()
        };
        let ads = vec![ad("1", "iPhone 16", "", 10), ad("2", "Samsung", "", 10)];
        assert_eq!(apply(&cfg, ads).len(), 1);
    }

    #[test]
    fn region_matches_address() {
        let cfg = FilterCfg {
            region: Some("краснодар".to_owned()),
            ..FilterCfg::allow_all()
        };
        let mut a = ad("1", "t", "", 1);
        a.formatted_address = Some("Краснодар, ул. Красная".to_owned());
        let ads = vec![a, ad("2", "t", "", 1)];
        assert_eq!(apply(&cfg, ads).len(), 1);
    }

    #[test]
    fn max_and_min_price() {
        let cfg = FilterCfg {
            max_price: Some(100),
            min_price: 50,
            ..FilterCfg::allow_all()
        };
        let ads = vec![
            ad("1", "t", "", 10),
            ad("2", "t", "", 75),
            ad("3", "t", "", 500),
        ];
        let out = apply(&cfg, ads);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "2");
    }

    #[test]
    fn max_age_drops_stale_and_unknown() {
        let cfg = FilterCfg {
            max_age_sec: 3600,
            ..FilterCfg::allow_all()
        };
        let mut fresh = ad("1", "t", "", 1);
        fresh.sort_time_stamp = Some(now_ms() as i64 - 1000);
        let mut stale = ad("2", "t", "", 1);
        stale.sort_time_stamp = Some(now_ms() as i64 - 10_000_000);
        let out = apply(&cfg, vec![fresh, stale, ad("3", "t", "", 1)]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "1");
    }

    #[test]
    fn seller_blacklist_exact() {
        let cfg = FilterCfg {
            sellers_blacklist: vec!["spammer".to_owned()],
            ..FilterCfg::allow_all()
        };
        let mut a = ad("1", "t", "", 1);
        a.seller_id = Some("spammer".to_owned());
        let mut b = ad("2", "t", "", 1);
        b.seller_id = Some("goodshop".to_owned());
        let out = apply(&cfg, vec![a, b]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].seller_id.as_deref(), Some("goodshop"));
    }

    /// Референс: старая цепочка из восьми независимых проходов (как было
    /// до Фазы 5). Служит эталоном эквивалентности одного прохода.
    fn chain(cfg: &FilterCfg, ads: Vec<Listing>) -> Vec<Listing> {
        let pass_price = |ad: &Listing| {
            let max = cfg.max_price.filter(|m| *m > 0).unwrap_or(u64::MAX);
            let value = ad.price.unwrap_or(0);
            value >= cfg.min_price && value <= max
        };
        let words: Vec<String> = cfg
            .keywords_black
            .iter()
            .map(|w| w.trim().to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        let pass_black = move |ad: &Listing| {
            words.is_empty() || !words.iter().any(|w| ad.search_text().contains(w.as_str()))
        };
        let whites: Vec<String> = cfg
            .keywords_white
            .iter()
            .map(|w| w.trim().to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        let pass_white = move |ad: &Listing| {
            whites.is_empty() || whites.iter().any(|w| ad.search_text().contains(w.as_str()))
        };
        let geo = cfg
            .region
            .as_ref()
            .map(|g| g.trim().to_lowercase())
            .filter(|g| !g.is_empty());
        let pass_region = move |ad: &Listing| match &geo {
            None => true,
            Some(g) => ad
                .formatted_address
                .as_deref()
                .is_some_and(|a| a.to_lowercase().contains(g.as_str())),
        };
        let bad: Vec<String> = cfg
            .sellers_blacklist
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let pass_seller = move |ad: &Listing| match ad.seller_id.as_deref() {
            None => true,
            Some(s) => !bad.iter().any(|b| *b == *s),
        };
        let now = now_ms();
        let pass_age = move |ad: &Listing| {
            if cfg.max_age_sec == 0 {
                return true;
            }
            let Some(stamp) = ad.sort_time_stamp else {
                return false;
            };
            now.saturating_sub(i128::from(stamp)) <= i128::from(cfg.max_age_sec) * 1000
        };
        ads.into_iter()
            .filter(|ad| pass_price(ad))
            .filter(|ad| pass_black(ad))
            .filter(|ad| pass_white(ad))
            .filter(|ad| pass_region(ad))
            .filter(|ad| pass_seller(ad))
            .filter(|ad| pass_age(ad))
            .filter(|ad| !(cfg.ignore_reserved && ad.is_reserved))
            .filter(|ad| !(cfg.ignore_promotion && ad.is_promotion))
            .collect()
    }

    /// Разнообразный набор объявлений для сравнительных тестов.
    fn zoo() -> Vec<Listing> {
        let mut a = ad("1", "iPhone 16 Pro", "как новый", 90_000);
        a.seller_id = Some("goodshop".to_owned());
        a.formatted_address = Some("Краснодар, ул. Красная, 1".to_owned());
        a.sort_time_stamp = Some(now_ms() as i64 - 60_000);
        let mut b = ad("2", "Бульдозер", "太空", 5);
        b.seller_id = Some("spammer".to_owned());
        b.is_reserved = true;
        let mut c = ad("3", "Samsung", "", 100_000);
        c.is_promotion = true;
        c.sort_time_stamp = Some(now_ms() as i64 - 10_000_000);
        vec![a, b, c, ad("4", "", "", 0)]
    }

    /// Фаза 5: один проход даёт тот же набор, что и цепочка восьми проходов.
    #[test]
    fn single_pass_matches_chain() {
        let configs = vec![
            FilterCfg::allow_all(),
            FilterCfg {
                min_price: 10,
                max_price: Some(99_000),
                ..FilterCfg::allow_all()
            },
            FilterCfg {
                keywords_black: vec!["бульдозер".to_owned(), "  ".to_owned()],
                keywords_white: vec!["IPHONE".to_owned(), "samsung".to_owned()],
                ..FilterCfg::allow_all()
            },
            FilterCfg {
                region: Some("  Краснодар ".to_owned()),
                sellers_blacklist: vec!["goodshop".to_owned()],
                max_age_sec: 3600,
                ignore_reserved: true,
                ignore_promotion: true,
                ..FilterCfg::allow_all()
            },
            FilterCfg {
                max_price: Some(0),
                keywords_white: vec![" ".to_owned()],
                ..FilterCfg::allow_all()
            },
        ];
        for cfg in configs {
            let one = apply(&cfg, zoo());
            let old = chain(&cfg, zoo());
            assert_eq!(
                one.iter().map(|a| &a.id).collect::<Vec<_>>(),
                old.iter().map(|a| &a.id).collect::<Vec<_>>(),
                "несовпадение набора для {:?}",
                cfg.keywords_black
            );
        }
    }

    /// Слова из одних пробелов — фильтр выключен (как пустой список).
    #[test]
    fn whitespace_only_words_disable_filter() {
        let cfg = FilterCfg {
            keywords_black: vec![" ".to_owned(), "\t".to_owned()],
            keywords_white: vec![" ".to_owned()],
            ..FilterCfg::allow_all()
        };
        assert_eq!(apply(&cfg, zoo()).len(), zoo().len());
    }

    /// Чёрный и белый списки одновременно: пересечение работает в один проход.
    #[test]
    fn black_and_white_together() {
        let cfg = FilterCfg {
            keywords_black: vec!["samsung".to_owned()],
            keywords_white: vec!["iphone".to_owned()],
            ..FilterCfg::allow_all()
        };
        let out = apply(&cfg, zoo());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "1");
    }
}
