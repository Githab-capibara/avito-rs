//! Baseline-бенч хранилища (ADR-13). Запуск: `cargo run --release --example bench_storage`
//!
//! Baseline (20.11.2026, rusqlite 0.32 + WAL, 1000 строк, после ADR-13):
//! - `is_seen_batch` (prepare_cached): 3.08 мс — было 7.34 мкс с `prepare`
//!   на каждую строку (×2.4);
//! - `mark_seen_batch` (1 транзакция): 2.94 мс (как было);
//! - `set_price` ×1000 авто-коммитом: 12.34 мс (легаси-путь, оставлен для бенча);
//! - `set_prices` батчем: 0.87 мс — ×14 к циклу.
//!
//! Замер `synchronous`: на tmp-диске FULL ≈ NORMAL (кэш WAL) — эффект NORMAL
//! начинается на боевом диске с fsync. Измеряется раз в квартал, не в CI.

use std::time::Instant;

use avito_rs::dto::Listing;
use avito_rs::storage::SqliteStore;

fn listing(id: &str, price: Option<u64>) -> Listing {
    Listing {
        id: id.to_owned(),
        price,
        ..Listing::default()
    }
}

fn bench<T>(label: &str, iters: usize, mut f: impl FnMut() -> T) {
    f();
    let start = Instant::now();
    for _ in 0..iters {
        std::hint::black_box(f());
    }
    println!("{label:<58} {:>11?} / op", start.elapsed() / iters as u32);
}

const UPSERT: &str = "INSERT INTO prices (id, price, changed_at) VALUES (?1, ?2, 0)\
                  ON CONFLICT(id) DO UPDATE SET price = excluded.price, changed_at = excluded.changed_at";

fn main() {
    let dir = std::env::temp_dir().join(format!("avito-bench-db-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let store = SqliteStore::open(&dir.join("bench.db")).expect("db");

    let n = 1000;
    let ads: Vec<Listing> = (0..n)
        .map(|i| listing(&i.to_string(), Some(10_000 + i)))
        .collect();

    bench("is_seen_batch (prepare_cached, ADR-13)", 5, || {
        store.is_seen_batch(&ads).unwrap().len()
    });
    bench("mark_seen_batch (1 транзакция)", 5, || {
        store.mark_seen_batch(&ads).unwrap()
    });
    bench(
        "set_price ×1000 (авто-коммит) — легаси-путь",
        5,
        || {
            for ad in &ads {
                store.set_price(&ad.id, ad.price.unwrap()).unwrap();
            }
        },
    );
    bench(
        "set_prices ×1000 батчем (прод, ADR-13)",
        5,
        || {
            store
                .set_prices(
                    &ads.iter()
                        .map(|ad| (ad.id.as_str(), ad.price.unwrap()))
                        .collect::<Vec<_>>(),
                )
                .unwrap()
        },
    );

    // Целевая форма (ADR-13, появится в storage в Фазе 2): одна транзакция +
    // prepare_cached. Замеряем «как должно стать», чтобы baseline был честным.
    {
        use rusqlite::Connection;
        let conn = Connection::open(dir.join("bench.db")).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        bench(
            "то же 1000 upsert ОДНОЙ транзакцией + prepare_cached",
            5,
            || {
                let tx = conn.unchecked_transaction().unwrap();
                {
                    let mut st = tx.prepare_cached(UPSERT).unwrap();
                    for ad in &ads {
                        st.execute(rusqlite::params![ad.id, ad.price.unwrap() as i64])
                            .unwrap();
                    }
                }
                tx.commit().unwrap()
            },
        );
        for pragma in ["PRAGMA synchronous=FULL;", "PRAGMA synchronous=NORMAL;"] {
            conn.execute_batch(pragma).unwrap();
            bench(
                &format!("...одной транзакцией, {pragma}"),
                5,
                || {
                    let tx = conn.unchecked_transaction().unwrap();
                    {
                        let mut st = tx.prepare_cached(UPSERT).unwrap();
                        for ad in &ads {
                            st.execute(rusqlite::params![ad.id, ad.price.unwrap() as i64])
                                .unwrap();
                        }
                    }
                    tx.commit().unwrap()
                },
            );
        }
    }
}
