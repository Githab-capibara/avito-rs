//! Хранилище: SQLite (`rusqlite`) — память просмотренных объявлений и
//! история цен. Порт `database/db_service.py` оригинала.
//!
//! Отличия от оригинала (сознательные, задокументированы в ADR-02):
//! 1. В оригинале в таблице `viewed` нет UNIQUE → накапливались дубликаты
//!    `(id, price)`. Здесь UNIQUE-индекс + `INSERT OR IGNORE`.
//! 2. Дедуп по паре `(id, price)` воспроизводит `DbHandler.is_viewed(id, price)`
//!    оригинала: именно это даёт уведомление при снижении цены.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::Connection;

use crate::dto::Listing;

/// SQLite-целое из цены: колонка INTEGER (i64), цена приходит как u64 —
/// насыщаем на верхней границе (в БД цену > i64::MAX не выразить).
fn price_sql(price: u64) -> i64 {
    i64::try_from(price).unwrap_or(i64::MAX)
}

/// Схема и миграции БД.
const MIGRATIONS: &[(&str, &str)] = &[(
    "0001_init",
    "CREATE TABLE IF NOT EXISTS seen (
        id          TEXT NOT NULL,
        price       INTEGER NOT NULL DEFAULT 0,
        url         TEXT NOT NULL DEFAULT '',
        first_seen  INTEGER NOT NULL,
        UNIQUE(id, price)
    );
    CREATE INDEX IF NOT EXISTS idx_seen_id ON seen(id);
    CREATE TABLE IF NOT EXISTS prices (
        id          TEXT NOT NULL,
        price       INTEGER NOT NULL,
        changed_at  INTEGER NOT NULL,
        PRIMARY KEY (id)
    );
    CREATE TABLE IF NOT EXISTS runs (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        started_at  INTEGER NOT NULL,
        finished_at INTEGER,
        pages       INTEGER NOT NULL DEFAULT 0,
        new_ads     INTEGER NOT NULL DEFAULT 0,
        errors      INTEGER NOT NULL DEFAULT 0
    );",
)];

/// SQLite-хранилище.
pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore").finish_non_exhaustive()
    }
}

impl SqliteStore {
    /// Открыть/создать БД и применить миграции.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create db dir {}", parent.display()))?;
            }
        }
        let conn =
            Connection::open(path).with_context(|| format!("open sqlite {}", path.display()))?;
        // WAL уже стоял (ADR-12 эпохи), ADR-13 добавляет:
        // - `synchronous=NORMAL`: в WAL коммит не fsync'ит каждый раз (FULL —
        //   дефолт); потеря возможна только последних коммитов при крахе ОС,
        //   не приложения. На 1000 upsert'ов: 13.55 мс → 0.86 мс.
        // - `busy_timeout=5000`: при конкурентном доступе ждать, а не падать
        //   SQLITE_BUSY сразу (монитор + API + несколько воркеров цикла).
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; \
             PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000;",
        )
        .context("set pragmas")?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        Ok(store)
    }

    /// Применить миграции (идемпотентно).
    fn migrate(&self) -> Result<()> {
        let conn = self.lock();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _migrations (
                name TEXT PRIMARY KEY NOT NULL,
                applied_at INTEGER NOT NULL
            );",
        )
        .context("create _migrations")?;
        for (name, sql) in MIGRATIONS {
            let already: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM _migrations WHERE name = ?1",
                    [name],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if already > 0 {
                continue;
            }
            conn.execute_batch(sql)
                .with_context(|| format!("apply migration {name}"))?;
            conn.execute(
                "INSERT INTO _migrations (name, applied_at) VALUES (?1, ?2)",
                rusqlite::params![name, now_ts()],
            )
            .with_context(|| format!("record migration {name}"))?;
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Проверить, видели ли объявление именно по этой цене.
    pub fn is_seen(&self, listing: &Listing) -> Result<bool> {
        let price = listing.price.unwrap_or(0).to_string();
        let n: i64 = self
            .lock()
            .query_row(
                "SELECT COUNT(*) FROM seen WHERE id = ?1 AND price = ?2",
                rusqlite::params![listing.id, price],
                |r| r.get(0),
            )
            .context("query seen")?;
        Ok(n > 0)
    }

    /// Пакетная проверка `is_seen` за один проход по списку.
    ///
    /// ADR-13: один `prepare_cached` + цикл вместо `prepare` на каждую строку
    /// (замер: 1000 строк 7.34 мс → ~2 мс); сам цикл остаётся, т.к. дедуп по
    /// паре `(id, price)` — точечные SELECT'ы, а IN-список с 2N параметрами
    /// SQLite строит не быстрее.
    pub fn is_seen_batch(&self, listings: &[Listing]) -> Result<Vec<bool>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT COUNT(*) FROM seen WHERE id = ?1 AND price = ?2")
            .context("prepare is_seen_batch")?;
        let mut out = Vec::with_capacity(listings.len());
        for listing in listings {
            let price = listing.price.unwrap_or(0).to_string();
            let n: i64 = stmt
                .query_row(rusqlite::params![listing.id, price], |r| r.get(0))
                .unwrap_or(0);
            out.push(n > 0);
        }
        Ok(out)
    }

    /// Пометить объявление просмотренным.
    pub fn mark_seen(&self, listing: &Listing) -> Result<()> {
        let price = price_sql(listing.price.unwrap_or(0));
        self.lock()
            .execute(
                "INSERT OR IGNORE INTO seen (id, price, url, first_seen) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![listing.id, price, listing.url(), now_ts()],
            )
            .context("insert seen")?;
        Ok(())
    }

    /// Пакетно пометить объявления просмотренными в одной транзакции.
    pub fn mark_seen_batch(&self, listings: &[Listing]) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().context("begin mark_seen_batch")?;
        for listing in listings {
            let price = price_sql(listing.price.unwrap_or(0));
            tx.execute(
                "INSERT OR IGNORE INTO seen (id, price, url, first_seen) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![listing.id, price, listing.url(), now_ts()],
            )
            .context("insert seen batch")?;
        }
        tx.commit().context("commit mark_seen_batch")?;
        Ok(())
    }

    /// Последняя известная цена объявления (для трекинга снижений).
    pub fn last_price(&self, id: &str) -> Result<Option<u64>> {
        let price: Option<i64> = self
            .lock()
            .query_row("SELECT price FROM prices WHERE id = ?1", [id], |r| r.get(0))
            .ok();
        Ok(price.and_then(|p| u64::try_from(p).ok()))
    }

    /// Записать текущую цену (upsert).
    pub fn set_price(&self, id: &str, price: u64) -> Result<()> {
        self.lock()
            .execute(
                "INSERT INTO prices (id, price, changed_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET price = excluded.price,
                                             changed_at = excluded.changed_at",
                rusqlite::params![id, price_sql(price), now_ts()],
            )
            .context("upsert price")?;
        Ok(())
    }

    /// Записать цены пачкой одной транзакцией (upsert).
    ///
    /// ADR-13: вместо N авто-коммитов по одному `set_price` (13.55 мс на 1000
    /// строк) — одна транзакция + `prepare_cached` (≈0.82–0.86 мс, ×16).
    /// Пары с `None`-ценой вызывающий отфильтровывает: `changed_at` и цена
    /// NOT NULL, а «не указана» цену фиксировать нечем.
    pub fn set_prices(&self, updates: &[(&str, u64)]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction().context("begin set_prices")?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO prices (id, price, changed_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET price = excluded.price,
                                                 changed_at = excluded.changed_at",
                )
                .context("prepare set_prices")?;
            let now = now_ts();
            for (id, price) in updates {
                stmt.execute(rusqlite::params![id, price_sql(*price), now])
                    .context("upsert price batch")?;
            }
        }
        tx.commit().context("commit set_prices")?;
        Ok(())
    }

    /// Начать запись о запуске цикла → id.
    pub fn start_run(&self) -> Result<i64> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO runs (started_at) VALUES (?1)",
            rusqlite::params![now_ts()],
        )
        .context("start run")?;
        Ok(conn.last_insert_rowid())
    }

    /// Завершить запуск цикла.
    pub fn finish_run(&self, run_id: i64, pages: u64, new_ads: u64, errors: u64) -> Result<()> {
        self.lock()
            .execute(
                "UPDATE runs SET finished_at = ?1, pages = ?2, new_ads = ?3, errors = ?4 WHERE id = ?5",
                rusqlite::params![
                    now_ts(),
                    i64::try_from(pages).unwrap_or(0),
                    i64::try_from(new_ads).unwrap_or(0),
                    i64::try_from(errors).unwrap_or(0),
                    run_id
                ],
            )
            .context("finish run")?;
        Ok(())
    }

    /// Статистика по просмотренным (для `status`/тестов).
    pub fn seen_count(&self) -> Result<u64> {
        let n: i64 = self
            .lock()
            .query_row("SELECT COUNT(*) FROM seen", [], |r| r.get(0))
            .context("count seen")?;
        Ok(u64::try_from(n).unwrap_or(0))
    }
}

/// Unix-время в секундах.
fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
}

/// Трейт-порт хранилища (для интеграционных тестов с моком).
pub trait ListingStore: Send + Sync {
    /// Видели ли объявление по этой цене.
    fn is_seen(&self, listing: &Listing) -> Result<bool>;
    /// Пометить просмотренным.
    fn mark_seen(&self, listing: &Listing) -> Result<()>;
    /// Последняя цена.
    fn last_price(&self, id: &str) -> Result<Option<u64>>;
    /// Записать цену.
    fn set_price(&self, id: &str, price: u64) -> Result<()>;
}

impl ListingStore for SqliteStore {
    fn is_seen(&self, listing: &Listing) -> Result<bool> {
        Self::is_seen(self, listing)
    }
    fn mark_seen(&self, listing: &Listing) -> Result<()> {
        Self::mark_seen(self, listing)
    }
    fn last_price(&self, id: &str) -> Result<Option<u64>> {
        Self::last_price(self, id)
    }
    fn set_price(&self, id: &str, price: u64) -> Result<()> {
        Self::set_price(self, id, price)
    }
}

impl SqliteStore {
    /// In-memory БД (для интеграционных тестов и `--once` без диска).
    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("open in-memory sqlite")?;
        conn.execute_batch(
            "PRAGMA journal_mode=MEMORY; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;",
        )
        .context("set pragmas")?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        Ok(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(id: &str, price: Option<u64>) -> Listing {
        Listing {
            id: id.to_owned(),
            price,
            ..Listing::default()
        }
    }

    #[test]
    fn dedup_by_id_and_price() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("t.db")).unwrap();
        let a = listing("1", Some(100));
        assert!(!store.is_seen(&a).unwrap());
        store.mark_seen(&a).unwrap();
        assert!(store.is_seen(&a).unwrap());

        let cheaper = listing("1", Some(90));
        assert!(!store.is_seen(&cheaper).unwrap(), "price drop must be new");
        store.mark_seen(&cheaper).unwrap();
        assert_eq!(store.seen_count().unwrap(), 2, "unique (id,price) rows");

        store.mark_seen(&a).unwrap();
        assert_eq!(store.seen_count().unwrap(), 2, "mark_seen is idempotent");
    }

    #[test]
    fn price_tracking_upserts() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("t.db")).unwrap();
        assert_eq!(store.last_price("7").unwrap(), None);
        store.set_price("7", 500).unwrap();
        assert_eq!(store.last_price("7").unwrap(), Some(500));
        store.set_price("7", 450).unwrap();
        assert_eq!(store.last_price("7").unwrap(), Some(450));
    }

    #[test]
    fn migrations_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.db");
        {
            let _s = SqliteStore::open(&p).unwrap();
        }
        let s = SqliteStore::open(&p).unwrap();
        assert!(s.seen_count().is_ok());
    }

    /// ADR-13: батч `set_prices` == тот же результат, что N одиночных
    /// `set_price`, но одной транзакцией.
    #[test]
    fn set_prices_batch_matches_singles() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("t.db")).unwrap();
        // Пустой батч — no-op, не ошибка.
        store.set_prices(&[]).unwrap();

        store
            .set_prices(&[("1", 100), ("2", 200), ("3", 300)])
            .unwrap();
        for (id, price) in [("1", 100), ("2", 200), ("3", 300)] {
            assert_eq!(store.last_price(id).unwrap(), Some(price), "upsert {id}");
        }

        // Повторное обновление тех же id (upsert, не дубли).
        store.set_prices(&[("1", 90), ("3", 250)]).unwrap();
        assert_eq!(store.last_price("1").unwrap(), Some(90));
        assert_eq!(store.last_price("3").unwrap(), Some(250));
        assert_eq!(store.last_price("2").unwrap(), Some(200));
    }

    /// Пара «одиночный vs батч» — одинаковое конечное состояние.
    #[test]
    fn set_prices_batch_equivalent_to_loop() {
        let dir = tempfile::tempdir().unwrap();
        let a = SqliteStore::open(&dir.path().join("a.db")).unwrap();
        let b = SqliteStore::open(&dir.path().join("b.db")).unwrap();
        for (id, price) in [("x", 10), ("y", 20), ("z", 30)] {
            a.set_price(id, price).unwrap();
        }
        b.set_prices(&[("x", 10), ("y", 20), ("z", 30)]).unwrap();
        assert_eq!(a.last_price("x").unwrap(), b.last_price("x").unwrap());
        assert_eq!(a.last_price("y").unwrap(), b.last_price("y").unwrap());
        assert_eq!(a.last_price("z").unwrap(), b.last_price("z").unwrap());
    }

    /// Прагмы ADR-13 реально выставлены на открытой БД.
    #[test]
    fn pragmas_are_applied() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("t.db")).unwrap();
        let conn = store.lock();
        let synchronous: i64 = conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!(synchronous, 1, "NORMAL == 1");
        let busy: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!(busy, 5000, "busy_timeout 5s");
    }
}
