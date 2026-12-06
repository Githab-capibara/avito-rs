# Документация avito-rs

| Документ | Назначение |
|----------|------------|
| [config-reference.md](config-reference.md) | Полный список ключей TOML с дефолтами и типами |
| [design/01-migration-and-performance-plan.md](design/01-migration-and-performance-plan.md) | План миграции библиотек + горячий путь + GPU (статус Plan; Фазы 0–5 выполнены) |
| [adr/](adr/) | Архитектурные решения (формат Michael Nygard) |
| [../config.example.toml](../config.example.toml) | Рабочий стартовый конфиг (все ключи) |

| ADR | Решение |
|----|---------|
| [01](adr/01-blocking-url-converter.md) | Конвертер «заблокированных» URL |
| [02](adr/02-no-notif-sdks.md) | Без SDK для Telegram/VK |
| [03](adr/03-camelcase-item-fields.md) | camelCase в полях Авито |
| [04](adr/04-lib-bin-split.md) | Разделение lib/bin под тесты |
| [05](adr/05-api-base-override-for-testability.md) | `api_base_override` для e2e |
| [06](adr/06-rest-api-serve-subcommand.md) | Команда `serve` (feature `api`) |
| [07](adr/07-toml-1.md) | toml 1.2 + позиция ошибки в парсере конфига |
| [08](adr/08-wreq-migration.md) | Рантайм-стек HTTP на `wreq` (JA3/JA4) |
| [09](adr/09-sonic-rs-json.md) | Hot-path JSON на `sonic-rs` (SIMD) |
| [10](adr/10-tl-html-fallback.md) | HTML-fallback на `tl` вместо мёртвого `scraper` |
| [11](adr/11-otel-feature-flag.md) | OTLP-экспорт только за фичей `otel` |
| [12](adr/12-single-pass-typed-json.md) | Типизированный JSON одним проходом (Accepted, ×1.6) |
| [13](adr/13-rusqlite-batched-writes.md) | Батч-записи SQLite + прагмы WAL (Accepted) |
| [14](adr/14-actix-web-api.md) | REST API на `actix-web` вместо axum (Accepted) |
| [15](adr/15-wreq-emulation-reqwest-to-dev-deps.md) | Эмуляция JA3/JA4 в `wreq`; `reqwest` → dev-deps (Accepted) |
| [16](adr/16-cpu-over-gpu.md) | Парсинг остаётся на CPU, GPU-офлоад отклонён (Rejected) |
| [17](adr/17-phase5-hot-path-polish.md) | Фаза 5: однопроходные filters, буфер CSV, xlsx constant_memory (Accepted) |
| [18](adr/18-remove-unused-public-surface.md) | Удаление неиспользуемой публичной поверхности без изменения поведения (Accepted) |
| [19](adr/19-restore-metrics-counters.md) | Возврат счётчиков `notify_errors`/`blocks`, удалённых ADR-18 по ошибке (Accepted) |

## Связанные материалы

- `../README.md` — обзор, архитектура, быстрый старт.
- `../tests/` — golden-тесты (что проверяют: `tests/evals/main.rs`).
- `../evals/datasets/v1/` — фиксированные входы для golden-сверок.
