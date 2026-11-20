//! OpenTelemetry-экспорт: OTLP-трейсы + метрики, включаемые конфигом.
//!
//! Всё, что здесь есть, — адаптер поверх `opentelemetry`/`tracing-opentelemetry`.
//! Без него приложение работает ровно как раньше: `tracing` пишет в stderr,
//! а счётчики [`super::Metrics`] крутятся локально. Фича `otel` не меняет
//! поведение, пока в конфиге не задан `otel_endpoint`.
//!
//! Инструментация минимальная намеренно (YAGNI):
//! * один span на fetch/parse/notify события уже есть в коде — их и экспортируем;
//! * метрики экспортируются через крейт `metrics`, который proxy'ит в OTLP;
//! * никаких собственных ресурсных атрибутов сверх `service.name`.

use std::time::Duration;

use anyhow::Result;
use opentelemetry::KeyValue;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
use opentelemetry_sdk::trace::SdkTracerProvider;
use opentelemetry_sdk::Resource;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer as _;

/// Имя сервиса в экспортируемых данных.
const SERVICE_NAME: &str = "avito-rs";

/// Конфиг OTLP (из `[observability]` конфига приложения).
#[derive(Debug, Clone)]
pub struct OtelCfg {
    /// OTLP-эндпоинт коллектора (`http://host:4317` или `http://host:4318`).
    pub endpoint: String,
    /// Интервал отправки метрик (секунды).
    pub metrics_interval_s: u64,
}

impl OtelCfg {
    /// Собрать из полей конфига; `None` — если эндпоинт пуст (фича выключена).
    pub fn from_parts(endpoint: &str, metrics_interval_s: u64) -> Option<Self> {
        let endpoint = endpoint.trim();
        (!endpoint.is_empty()).then(|| Self {
            endpoint: endpoint.to_owned(),
            metrics_interval_s: metrics_interval_s.max(1),
        })
    }
}

/// Всё установленное состояние OTLP, живущее до конца процесса.
///
/// `Drop` флашит и shutdown'ит провайдеры — без этого последние батчи
/// спанов/метрик теряются при выходе.
pub struct OtelGuard {
    tracer_provider: SdkTracerProvider,
    meter_provider: SdkMeterProvider,
}

impl OtelGuard {
    /// Поднять OTLP-слой поверх текущего `tracing`- subscriber'а.
    ///
    /// # Errors
    /// Билдер экспортера отклонил эндпоинт/протокол (например, невалидный URL).
    pub fn init(cfg: &OtelCfg, log_level: tracing::Level) -> Result<Self> {
        let resource = Resource::builder_empty()
            .with_service_name(SERVICE_NAME.to_owned())
            .build();

        // --- traces ---
        let span_exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .with_endpoint(cfg.endpoint.clone())
            .build()?;
        let tracer_provider = SdkTracerProvider::builder()
            .with_batch_exporter(span_exporter)
            .with_resource(resource.clone())
            .build();
        opentelemetry::global::set_tracer_provider(tracer_provider.clone());
        let tracer = opentelemetry::global::tracer(SERVICE_NAME);
        let telemetry = tracing_opentelemetry::OpenTelemetryLayer::new(tracer).with_filter(
            tracing_subscriber::filter::LevelFilter::from_level(log_level),
        );

        // --- logs ---
        // Логи — тот же OTLP-канал: `EQUAL`/`OFF` по умолчанию отключён,
        // поэтому включаем только для warn+ (info/debug уже идут в stderr).
        let log_exporter = opentelemetry_otlp::LogExporter::builder()
            .with_tonic()
            .with_endpoint(cfg.endpoint.clone())
            .build()?;
        let log_appender = opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(
            &opentelemetry_sdk::logs::SdkLoggerProvider::builder()
                .with_batch_exporter(log_exporter)
                .with_resource(resource.clone())
                .build(),
        )
        .with_filter(tracing_subscriber::filter::LevelFilter::from_level(
            tracing::Level::WARN,
        ));

        // --- metrics ---
        // Метрики идут через `metrics` + opentelemetry-otlp напрямую;
        // ранний план был пустить их через recorder `metrics-exporter-prometheus`,
        // но код recorder не использовал — крейт удалён из зависимостей (Фаза 4).
        let reader = PeriodicReader::builder(
            opentelemetry_otlp::MetricExporter::builder()
                .with_tonic()
                .with_endpoint(cfg.endpoint.clone())
                .with_temporality(opentelemetry_sdk::metrics::Temporality::Cumulative)
                .build()?,
        )
        .with_interval(Duration::from_secs(cfg.metrics_interval_s))
        .build();
        let meter_provider = SdkMeterProvider::builder()
            .with_reader(reader)
            .with_resource(resource)
            .build();
        opentelemetry::global::set_meter_provider(meter_provider.clone());

        // Важно: `set_tracer_provider` до `.init()`, иначе tracing-opentelemetry
        // схватит no-op глобал.
        tracing_subscriber::registry()
            .with(telemetry)
            .with(log_appender)
            .init();

        Ok(Self {
            tracer_provider,
            meter_provider,
        })
    }
}

impl Drop for OtelGuard {
    fn drop(&mut self) {
        if let Err(e) = self.tracer_provider.force_flush() {
            tracing::warn!("otel: tracer flush failed: {e}");
        }
        if let Err(e) = self.meter_provider.shutdown() {
            tracing::warn!("otel: meter shutdown failed: {e}");
        }
        if let Err(e) = self.tracer_provider.shutdown() {
            tracing::warn!("otel: tracer shutdown failed: {e}");
        }
    }
}

/// Счётчик, зарегистрированный в OTel (через `metrics`, чтобы не тащить
/// глобальный meter в каждый вызов инкремента).
#[derive(Debug, Clone)]
pub struct OtelCounter {
    inner: metrics::Counter,
}

impl OtelCounter {
    /// Зарегистрировать именованный счётчик.
    #[must_use]
    pub fn new(name: &'static str, description: &'static str) -> Self {
        let inner =
            metrics::counter!(name, "service" => SERVICE_NAME, "description" => description);
        Self { inner }
    }

    /// +1
    pub fn inc(&self) {
        self.inner.increment(1);
    }
}

/// Атрибут-лейбл для span'а (обёртка, чтобы `KeyValue` не утекал в код вызова).
#[must_use]
pub fn attr(key: &'static str, value: impl Into<String>) -> KeyValue {
    KeyValue::new(key, value.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn otel_cfg_disabled_when_endpoint_blank() {
        assert!(OtelCfg::from_parts("", 30).is_none());
        assert!(OtelCfg::from_parts("   ", 30).is_none());
    }

    #[test]
    fn otel_cfg_parses_endpoint_and_clamps_interval() {
        let cfg = OtelCfg::from_parts("http://collector:4317", 0).expect("cfg");
        assert_eq!(cfg.endpoint, "http://collector:4317");
        assert_eq!(cfg.metrics_interval_s, 1, "нулевой интервал -> 1s");
        assert_eq!(
            OtelCfg::from_parts("http://c:4318", 42)
                .unwrap()
                .metrics_interval_s,
            42
        );
    }
}
