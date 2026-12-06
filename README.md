# avito-rs — Rust-порт parser_avito

[![crates.io](https://img.shields.io/badge/crates.io-pending-orange.svg)]()
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.98%2B-blue.svg)](https://www.rust-lang.org)
[![CI](https://github.com/Githab-capibara/avito-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/Githab-capibara/avito-rs/actions/workflows/ci.yml)
[![Repository](https://img.shields.io/badge/GitHub-Githab--capibara%2Favito--rs-181717?logo=github)](https://github.com/Githab-capibara/avito-rs)

> Монитор объявлений Авито: фильтры, дедупликация по цене, уведомления в
> Telegram/VK, экспорт CSV/XLSX. Порт Python-оригинала
> [`Duff89/parser_avito`](https://github.com/Duff89/parser_avito).

## Архитектура

```text
src/
├── lib.rs              публичный API (все модули)
├── main.rs             CLI: run / status / validate-config
├── dto.rs              конфиг + DTO (urls, filters, notifications, export)
├── providers/          сеть: avito.rs, telegram.rs, vk.rs, backoff.rs
├── extractors/         вытаскивание Listing из ответа API (v1_json, v2_html)
├── application/        фильтры + цикл монитора (Monitor)
├── storage/            SQLite (rusqlite): dedup по (id, price)
├── exporters/          CSV (12 колонок) + XLSX (feature xlsx, 14 колонок оригинала)
├── application/enrich.rs  обогащение: просмотры/описание из карточек
├── security/           Redactor: секреты не попадают в логи
├── observability/      tracing + метрики
└── api/                REST API (feature api, actix-web)

tests/                  интеграционные golden-тесты
evals/datasets/v1/      фиксированные входы/выходы для golden-сверок
```

Поток данных: `config.toml` → `AppConfig` → `Monitor::run_once` →
`AvitoClient::fetch` → `Extractor::extract` → `filters::apply` → dedup
(`SqliteStore`) → `CsvExporter` → (опционально) Telegram/VK.

## Быстрый старт

```bash
cargo build --release

cat > config.toml <<'TOMl'
interval_sec = 60
urls = ["https://www.avito.ru/krasnodar/telefony"]
db_path = "./database.db"

[filters]
max_price = 50000
region = "Краснодар"
keywords_black = ["ремонт", "на запчасти"]

[notifications]
telegram_bot_token = "123456:XXX"
telegram_chat_ids = [123456789]

[export]
dir = "./out"
format = "csv"
TOML

./target/release/avito-rs validate-config --config config.toml
./target/release/avito-rs run --config config.toml --once   # одиночный проход
./target/release/avito-rs run --config config.toml          # вечный цикл, Ctrl+C = стоп
./target/release/avito-rs status --config config.toml        # состояние БД
./target/release/avito-rs serve --config config.toml --bind 127.0.0.1:8080   # REST API (нужен --features api)
```

REST API (`serve`, feature `api`): `GET /status`, `GET /metrics`, `GET /urls` —
открыты; `POST /start`, `POST /stop`, `PUT /urls` — требуют заголовок
`x-api-key`, если в конфиге задан `[security] api_key` (иначе 401).

## Ключевые решения (ADR)
| Решение | Почему | Где |
|---------|--------|-----|
| `wreq` вместо `reqwest` в раннийме | JA3/JA4-эмуляция против блокировок Авито; `blocking` оставлен только в dev-dep тестов | [08](./docs/adr/08-wreq-migration.md) |
| Нет `teloxide` / `vk-sdk` | 4 метода Bot API и 3 метода VK API проще держать в wreq | [02](./docs/adr/02-no-notif-sdks.md) |
| `serde(rename_all = "camelCase")` на `Item` | Иначе `priceDetailed`/`urlPath` молча игнорировались | [03](./docs/adr/03-camelcase-item-fields.md) |
| lib + bin раздельно | интеграционные тесты (`tests/`) требуют публичного API | [04](./docs/adr/04-lib-bin-split.md) |
| `api_base_override` | e2e-прогон против мока Авито без cookies/прокси | [05](./docs/adr/05-api-base-override-for-testability.md) |
| Команда `serve` | модуль `src/api/` был мёртвым кодом без CLI-входа | [06](./docs/adr/06-rest-api-serve-subcommand.md) |
| Hot-path JSON на `sonic-rs` | SIMD-парсинг вместо `serde_json` на каталоге | [09](./docs/adr/09-sonic-rs-json.md) |
| Типизированный JSON одним проходом | убран round-trip и eager-парс в fetcher'е: страница 50 объявл. ~205–240 → ~140 мкс (×1.6); база — `cargo run --release --example bench_hot_path` | [12](./docs/adr/12-single-pass-typed-json.md) |
| HTML-fallback на `tl` | `scraper` числился зависимостью, но в коде не использовался | [10](./docs/adr/10-tl-html-fallback.md) |
| OTLP только за фичей `otel` | трейсы/метрики не должны тащить 75 крейтов в default-сборку | [11](./docs/adr/11-otel-feature-flag.md) |
| `actix-web` вместо `axum` | один HTTP-стек с `wreq`, поведение API 1:1, −25 крейтов в lock | [14](./docs/adr/14-actix-web-api.md) |
| `wreq-util` эмуляция Chrome131/Android | рукопожатие согласовано с UA (JA3/JA4) — антибан | [15](./docs/adr/15-wreq-emulation-reqwest-to-dev-deps.md) |
| Фаза 5: однопроходные filters, буфер CSV, xlsx constant_memory | filters ×1.5; xlsx 5000 строк — пик RSS 17.8 → 11.7 МБ | [17](./docs/adr/17-phase5-hot-path-polish.md) |
| Удаление неиспользуемой публичной поверхности | 10 `pub`-элементов без вызовов в репозитории, но контракт библиотеки сохранён | [18](./docs/adr/18-remove-unused-public-surface.md) |
| Возврат счётчиков `notify_errors`/`blocks` | ADR-18 удалил мутаторы, оставив поля `MetricsSnapshot`: API отдавал нули навсегда | [19](./docs/adr/19-restore-metrics-counters.md) |

## Feature flags

| Флаг | Включает | По умолчанию |
|------|----------|--------------|
| `api` | REST API (`actix-web`) + команда `serve` | выкл |
| `xlsx` | экспорт в `.xlsx` (`rust_xlsxwriter` 0.102, режим `constant_memory`) | выкл |
| `html-fallback` | v2-экстрактор через `<script data-mfe-state>` (`tl`) | выкл |
| `otel` | OTLP-экспорт трейсов, логов и метрик (`otel_endpoint` в конфиге) | выкл |

## Tests

```bash
cargo test --locked                 # default: unit + golden/e2e/integration
cargo test --locked --all-features  # полная матрица: 108 выполненных тестов
cargo test --locked --test evals    # извлечение, dedup, фильтры
cargo test --locked --test datasets # golden-сверка с evals/datasets/v1/*.json
cargo test --locked --test gen_datasets -- --ignored  # обновить датасеты
```

## Метрики

`GET /metrics` (и `status`, `serve`) отдают шесть счётчиков процесса —
все инкрементируются из кода (ADR-19):

| Поле | Инкремент | Где |
|------|-----------|-----|
| `pages` | страница каталога обработана | `Monitor::run_once` |
| `new_ads` | объявление прошло фильтры и дедуп | `Monitor::run_once` |
| `fetch_errors` | сетевой отказ/нечитаемое тело | `Monitor::run_once` |
| `parse_errors` | ошибка извлечения из ответа | `Monitor::run_once` |
| `notify_errors` | Telegram/VK не приняли сообщение | `main.rs` notify-замыкание |
| `blocks` | провайдер ответил 403/429/439 | `AvitoClient::request`, `report_block` |

При фиче `otel` каждый инкремент дублируется в OTLP как
`avito.<имя_поля>`.

Счётчики живут в памяти процесса и **не персистятся**: рестарт `run`
обнуляет их, а `blocks`, накопленный за прошлые запуски, не сохраняется.
Для долгосрочного наблюдения за блокировками используйте OTLP или логи
(`WARN` с причиной из `report_block`).

Проверки качества, которые выполняет CI:

```bash
cargo fmt --all --check
cargo clippy --locked --all-features --lib --bins -- -D warnings
cargo clippy --locked --all-features --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --all-features --no-deps
```

Матрица тестов CI — шесть комбинаций (дефолт, каждая фича, `all-features`
вместе), в каждой `cargo test --locked`:

| Фичи | Тестов пройдено |
|------|-----------------|
| (дефолт) | 81 |
| `api` | 91 |
| `xlsx` | 86 |
| `html-fallback` | 91 |
| `otel` | 83 |
| `api,html-fallback,xlsx` | 106 |
| все сразу | 108 |

MSRV 1.98 проверяется только сборкой — `cargo build --locked` и
`cargo build --locked --all-features`; clippy/fmt зависят от версии тулчейна
и не говорят о минимальной компилируемости.

Бенчимарки (release, минимум из 5–7 прогонов):

```bash
cargo run --release --example bench_hot_path                    # JSON, filters, CPU-цикл
cargo run --release --features xlsx --example bench_xlsx        # xlsx constant_memory
cargo run --release --features html-fallback --example bench_v2_html  # HTML-fallback
```
Сборка тянет BoringSSL через `btls-sys` — нужен C-тулчейн
(`cmake`, `perl`, `clang`/`cc`); на Arch это `pacman -S cmake perl clang`.
