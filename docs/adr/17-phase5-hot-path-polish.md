# 17. Phase 5 polish: single-pass filters, buffered CSV, constant-memory XLSX

- **Status:** Accepted — реализовано 20.11.2026 и закрывает Фазу 5 мастер-плана
  ([../design/01-migration-and-performance-plan.md](../design/01-migration-and-performance-plan.md) §3, §5.4).
- **Date:** 2026-11-20
- **Deciders:** @Githab-capibara
- **Related:** ADR-12 (single-pass JSON), ADR-13 (batched SQLite),
  ADR-10 (`tl` HTML fallback)

## Context

Master plan Фаза 5 — последняя, «полировка» горячего пути. Разведка кода нашла
четыре мишени:

1. `filters::apply` (application/filters.rs) прогонял объявления цепочкой из
   8+ проходов (`into_iter().filter()` на каждый предикат) — каждый проход
   пересобирал `Vec`, а `search_text()` конкатенировался заново в каждом
   словарном фильтре.
2. CSV-экспорт писал текстом без буферизации и без явного `flush` — корректно
   благодаря drop'у `BufWriter`-а внутри write-цепочки, но факт «данные уже на
   дисе» не был зафиксирован тестом.
3. `exporters/xlsx.rs`: `rust_xlsxwriter` 0.6.0 в `Cargo.lock` при актуальной
   0.102.0; книга строилась в памяти целиком (`Workbook::new(&path)` +
   `add_worksheet`), а на каждый `save` все 1000+ строк пересобирались — пик
   RSS рос с числом строк.
4. `v2_html` (HTML-fallback при блокировке мобильного API) — единственный
   непрофилированный участок hot-path.

Границы: пайплайн остаётся синхронным и однопоточным на страницу; смысл
семантики оригинала (openpyxl-style durable xlsx, ленивый `search_text`)
сохраняется.

## Decision

1. **`filters::apply` — один проход.** `Prepared::from_cfg` один раз
   нормализует слова/продавцов/регион и counting-пороги; `passes()` считает
   `search_text()` один раз на объявление и применяет все предикаты. Изменение
   только производительное: цепочка предикатов, их порядок и set membership
   идентичны (тест-эквивалентность по референс-цепочке в бенче).
2. **CSV — `BufWriter` + явный `flush`** в `ensure_header` и после цикла
   `save`; тест фиксирует flush после каждого `save`.
3. **`rust_xlsxwriter` 0.6 → 0.102 + feature `constant_memory`.** Ломающий API:
   `Workbook::new(&path)`/`close()` → `Workbook::new()` +
   `add_worksheet_with_constant_memory()` + `save(path)`; ячейки стремятся во
   временный файл (запись только по возрастанию строки — наш единственный
   писатель это выполняет). Сайдкар строк больше не клонируется лишний раз.
4. **`v2_html` оставлен как есть.** Профилирование показало, что путь
   фолбэка на ~50× дороже мобильного JSON и доминируется `tl::parse`
   (фиксированные ~290 мкс + ~65 мкс/КБ). Ручной байт-скан `<script
   data-mfe-state>` выиграл бы только в этом фолбэке и ценой расхождения с
   настоящим HTML-парсером (тесты отлавливают `sandbox`, entities, JS-escapes).

## Consequences

- **Easier:** filters ×1.48–1.55 на странице 50–500 объявлений (замер §5.4
  плана); xlsx при 5000 строк — пик RSS 17.8 → 11.7 МБ, время 1.74 → 1.32 с.
- **Harder:** `Cargo.toml` пришлось чистить от последнего manifest-warning
  (redundant `homepage`); два новых примера (`bench_xlsx`, `bench_v2_html`)
  обязаны компилироваться при любой комбинации фич — gating через
  `#[cfg(feature)]` на элементах + fallback-ветка в `main`.
- **Given up:** асимптотика `XlsxExporter::save` осталась O(всего строк) —
  осознанно: durable после каждого цикла монитора (семантика оригинала).
- **Migration:** ломающий API — только у крейта `rust_xlsxwriter` (внутренний);
  публичных типов крейта в API `avito_rs` нет; `XLSX_HEADERS`/`excel_safe`
  не менялись.

## Alternatives considered

- **Option A — rayon/immediate-ОК parallel filters:** rejected — пайплайн
  ждёт сеть >99 % времени; многопоточный парс фильтров на 500 объявл.
  добавляет шум планировщика (Фаза 3 уже зафиксировала это по замерам).
- **Option B — стриминг append в xlsx без пересборки (`low_memory`/zip-append):**
  rejected — xlsx (zip-контейнер) не поддерживает дешёвый append; оригинал тоже
  делает load+save; append пришлось бы реализовывать через zip-крейт и
  переписывать OOXML-части вручную — дороже, чем честная пересборка при
  нашей сотне строк за цикл.
- **Option C — ручной байт-скан `<script data-mfe-state>` в `v2_html`:** rejected
  for now — см. пункт 4 решения; пересмотреть, только если фолбэк станет
  горячим путём (и будет сетевой сценарий, где это так).