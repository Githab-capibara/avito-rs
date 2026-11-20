//! Провайдеры — единственное место с сетью (`providers/`).
//!
//! Всё остальное — чистые функции и хранилище. Фетчер отдаёт распарсенный
//! ответ и сырые байты; решение «как получать данные» (режим, прокси, cookies)
//! спрятано в [`AvitoClient`] за трейтом [`PageFetcher`].

pub mod avito;
pub mod backoff;
pub mod telegram;
pub mod vk;

/// Ответ fetcher'а: сырые байты + лениво разобранный JSON (ADR-12).
///
/// Тело больше не парсится eagerly: экстрактор читает страницу одним
/// типизированным проходом из `raw_body`, а `json()` парсит по требованию
/// (карточка в enrich, fallback в экстракторах) — один раз и с кэшем.
#[derive(Debug, Clone)]
pub struct FetchedPage {
    /// Запрошенный URL.
    pub url: String,
    /// HTTP-статус.
    pub status: u16,
    /// JSON-тело, разобранное при первом обращении к [`Self::json`].
    pub body: std::sync::OnceLock<Option<sonic_rs::Value>>,
    /// Сырые байты ответа.
    pub raw_body: Vec<u8>,
}

impl FetchedPage {
    /// Тело как строка (UTF-8 lossy).
    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.raw_body).into_owned()
    }

    /// Ленивый разбор тела как JSON (кэшируется; `None` — тело не JSON).
    #[must_use]
    pub fn json(&self) -> Option<&sonic_rs::Value> {
        self.body
            .get_or_init(|| sonic_rs::from_slice(&self.raw_body).ok())
            .as_ref()
    }

    /// Хелпер для тестов: JSON-ответ (тело уже разобрано).
    #[must_use]
    pub fn from_json(url: impl Into<String>, body: sonic_rs::Value) -> Self {
        let raw = body.to_string().into_bytes();
        Self {
            url: url.into(),
            status: 200,
            body: std::sync::OnceLock::from(Some(body)),
            raw_body: raw,
        }
    }

    /// Хелпер: сырые байты (JSON разберётся лениво при [`Self::json`]).
    #[must_use]
    pub fn from_bytes(url: impl Into<String>, raw: Vec<u8>) -> Self {
        Self {
            url: url.into(),
            status: 200,
            body: std::sync::OnceLock::new(),
            raw_body: raw,
        }
    }
}

/// Причина, по которой провайдер считает ответ блокировкой.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReason {
    /// 403 / 404 — нет доступа или ответа.
    Forbidden,
    /// 429 — слишком много запросов.
    TooManyRequests,
    /// 439 — спецкод Авито (файрвол QRATOR / проверка браузера).
    Fingerprint,
    /// Не flow-ошибка: детектор моря/фирмы сработал.
    BlockPage,
}

impl std::fmt::Display for BlockReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Forbidden => "403",
            Self::TooManyRequests => "429",
            Self::Fingerprint => "439",
            Self::BlockPage => "block-page",
        };
        f.write_str(s)
    }
}

/// Трейт-порт фетчера. Одна реализация (Avito), но тесты берут мок.
///
/// Нативный `async fn` в трейте (Rust ≥1.75) — без крейта `async-trait`.
///
/// clippy жалуется на отсутствие auto-trait bounds — осознанный трейд-офф:
/// свой трейт дешевле, чем крейт `async-trait`.
#[allow(async_fn_in_trait)]
pub trait PageFetcher: Send + Sync {
    /// Получить страницу/JSON.
    async fn fetch(&self, url: &str) -> anyhow::Result<FetchedPage>;

    /// Сообщить провайдеру, что ответ был признан блокировкой.
    async fn report_block(&self, _reason: BlockReason) {}
}

/// Выбор целевого режима fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    /// Список объявлений.
    Catalog,
    /// Карточка конкретного объявления.
    Item,
}
