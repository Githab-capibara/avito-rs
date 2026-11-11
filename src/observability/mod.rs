//! Наблюдаемость: `tracing`-спаны, счётчики метрик, ротация логов.
//!
//! Порт `logger.py` (функция `get_logger`) + `utils/log_cleanup.py`
//! (`clean_old_logs`: возраст + лимит файлов).

pub mod cleanup;

#[cfg(feature = "otel")]
pub mod otel;

use crate::dto::ObservabilityCfg;
use std::sync::atomic::{AtomicU64, Ordering};

/// Счётчики процесса (атомики; при фиче `otel` те же инкременты дублируются
/// в OTLP через `bump_otel`).
#[derive(Debug, Default)]
pub struct Metrics {
    pages: AtomicU64,
    new_ads: AtomicU64,
    fetch_errors: AtomicU64,
    parse_errors: AtomicU64,
    notify_errors: AtomicU64,
    blocks: AtomicU64,
}

impl Metrics {
    /// Пустые метрики.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pages: AtomicU64::new(0),
            new_ads: AtomicU64::new(0),
            fetch_errors: AtomicU64::new(0),
            parse_errors: AtomicU64::new(0),
            notify_errors: AtomicU64::new(0),
            blocks: AtomicU64::new(0),
        }
    }

    fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Инкремент в OTLP (no-op без фичи `otel`).
    ///
    /// `metrics::counter!` возвращает глобальный handle: после инициализации
    /// recorder'а инкремент уходит в OTLP, до инициализации — тихо теряется.
    /// Handle'ы кэшируются в `OnceLock`, чтобы не резолвить рекордер каждый раз.
    #[cfg(feature = "otel")]
    fn bump_otel(&self, name: &'static str) {
        use std::sync::OnceLock;
        static PAGES: OnceLock<metrics::Counter> = OnceLock::new();
        static NEW_ADS: OnceLock<metrics::Counter> = OnceLock::new();
        static FETCH: OnceLock<metrics::Counter> = OnceLock::new();
        static PARSE: OnceLock<metrics::Counter> = OnceLock::new();
        static NOTIFY: OnceLock<metrics::Counter> = OnceLock::new();
        static BLOCKS: OnceLock<metrics::Counter> = OnceLock::new();
        let slot = match name {
            "avito.pages" => &PAGES,
            "avito.new_ads" => &NEW_ADS,
            "avito.fetch_errors" => &FETCH,
            "avito.parse_errors" => &PARSE,
            "avito.notify_errors" => &NOTIFY,
            _ => &BLOCKS,
        };
        slot.get_or_init(|| metrics::counter!(name, "service" => "avito-rs"))
            .increment(1);
    }

    fn load(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }

    #[doc(hidden)]
    pub fn inc_pages(&self) {
        Self::bump(&self.pages);
        #[cfg(feature = "otel")]
        self.bump_otel("avito.pages");
    }
    #[doc(hidden)]
    pub fn inc_new_ads(&self) {
        Self::bump(&self.new_ads);
        #[cfg(feature = "otel")]
        self.bump_otel("avito.new_ads");
    }
    #[doc(hidden)]
    pub fn inc_fetch_errors(&self) {
        Self::bump(&self.fetch_errors);
        #[cfg(feature = "otel")]
        self.bump_otel("avito.fetch_errors");
    }
    #[doc(hidden)]
    pub fn inc_parse_errors(&self) {
        Self::bump(&self.parse_errors);
        #[cfg(feature = "otel")]
        self.bump_otel("avito.parse_errors");
    }
    #[doc(hidden)]
    pub fn inc_notify_errors(&self) {
        Self::bump(&self.notify_errors);
        #[cfg(feature = "otel")]
        self.bump_otel("avito.notify_errors");
    }
    #[doc(hidden)]
    pub fn inc_blocks(&self) {
        Self::bump(&self.blocks);
        #[cfg(feature = "otel")]
        self.bump_otel("avito.blocks");
    }

    /// Снимок всех счётчиков.
    #[must_use]
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            pages: Self::load(&self.pages),
            new_ads: Self::load(&self.new_ads),
            fetch_errors: Self::load(&self.fetch_errors),
            parse_errors: Self::load(&self.parse_errors),
            notify_errors: Self::load(&self.notify_errors),
            blocks: Self::load(&self.blocks),
        }
    }
}

/// Снимок метрик (для `status`, API, тестов).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct MetricsSnapshot {
    /// Обработано страниц.
    pub pages: u64,
    /// Новых объявлений.
    pub new_ads: u64,
    /// Ошибок сети.
    pub fetch_errors: u64,
    /// Ошибок парсинга.
    pub parse_errors: u64,
    /// Ошибок уведомлений.
    pub notify_errors: u64,
    /// Зафиксировано блокировок.
    pub blocks: u64,
}

/// Инициализировать `tracing-subscriber` из конфига + ротация логов.
pub fn init_logging(cfg: &ObservabilityCfg) -> anyhow::Result<OtelHandle> {
    std::fs::create_dir_all(&cfg.log_dir).map_err(|e| anyhow::anyhow!("create log dir: {e}"))?;

    let level: tracing::Level = cfg.log_level.parse().unwrap_or(tracing::Level::INFO);

    #[cfg(feature = "otel")]
    if let Some(otel_cfg) =
        otel::OtelCfg::from_parts(&cfg.otel_endpoint, cfg.otel_metrics_interval_s)
    {
        return match otel::OtelGuard::init(&otel_cfg, level) {
            Ok(guard) => {
                // OTLP-слой уже init'нут в guard'е; stderr добавляем к нему же
                // через `set_default`-совместимый путь — ниже оставлена ветка
                // без otel для сборок без фичи.
                Ok(OtelHandle::new(guard))
            }
            Err(e) => {
                tracing::error!("otel init failed, stderr only: {e}");
                init_stderr(level)?;
                Ok(OtelHandle::none())
            }
        };
    }

    let _ = level;
    init_stderr(level)?;
    Ok(OtelHandle::none())
}

fn init_stderr(level: tracing::Level) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(true)
        .init();
    Ok(())
}

/// Владелец OTLP-провайдеров; держать до конца процесса.
pub struct OtelHandle {
    #[cfg(feature = "otel")]
    _guard: Option<otel::OtelGuard>,
}

impl OtelHandle {
    #[cfg(feature = "otel")]
    const fn new(guard: otel::OtelGuard) -> Self {
        Self {
            _guard: Some(guard),
        }
    }

    #[cfg(feature = "otel")]
    const fn none() -> Self {
        Self { _guard: None }
    }

    #[cfg(not(feature = "otel"))]
    const fn none() -> Self {
        Self {}
    }
}
