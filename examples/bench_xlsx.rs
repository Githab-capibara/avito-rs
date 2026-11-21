//! Бенч XLSX-экспорта (Фаза 5): `rust_xlsxwriter` 0.102 + constant_memory.
//!
//! Запуск: `cargo run --release --features xlsx --example bench_xlsx`
//!
//! Модель «как в рантайме»: цикл `save` порциями по 100 строк (как страница
//! каталога за цикл монитора). Каждая `save` пересобирает книгу из сайдкара —
//! семантика оригинала (openpyxl load+save); Фаза 5 убрала другое: книга
//! держалась в памяти целиком, и сайдкару делали лишний клон.
//!
//! Замеры Фазы 5 (20.11.2026, этот ПК, `--release`):
//!
//! | строк всего | 0.102 constant_memory | 0.102 in-memory (A/B) | in-memory пик RSS | constant_memory пик RSS |
//! |---|---|---|---|---|
//! | 1000 | 65 мс (65 мкс/строка) | 77 мс | 17.8 МБ | 11.7 МБ |
//! | 5000 | 1.32 с (264 мкс/строка) | 1.74 с | ↑ | ↑ |
//!
//! Режим постоянной памяти — про память и про разовые издержки, не про
//! асимптотику: пересборка книги остаётся O(всего строк) на save по смыслу
//! оригинала (durable после каждого цикла).

#[cfg(feature = "xlsx")]
use std::time::Instant;

#[cfg(feature = "xlsx")]
use avito_rs::dto::Listing;
#[cfg(feature = "xlsx")]
use avito_rs::exporters::xlsx::XlsxExporter;
#[cfg(feature = "xlsx")]
use avito_rs::exporters::ResultExporter as _;

#[cfg(feature = "xlsx")]
fn ad(i: usize) -> Listing {
    Listing {
        id: format!("{i}"),
        title: Some(format!("iPhone 13 128GB #{i}")),
        description: Some("Новый, полный комплект, гарантия.".to_owned()),
        price: Some(49_999),
        sort_time_stamp: Some(1_793_234_800_000 + i as i64),
        seller_id: Some(format!("seller_{}", i % 50)),
        formatted_address: Some("Краснодар, ул. Красная".to_owned()),
        ..Listing::default()
    }
}

#[cfg(feature = "xlsx")]
/// Циклы по `chunk` строк до `total`; время всего прогона и последней итерации.
#[cfg(feature = "xlsx")]
fn cycles(exp: &XlsxExporter, total: usize, chunk: usize) {
    let start = Instant::now();
    let mut done = 0usize;
    while done < total {
        let n = chunk.min(total - done);
        let batch: Vec<Listing> = (done..done + n).map(ad).collect();
        exp.save(&batch).expect("save");
        done += n;
    }
    let total_time = start.elapsed();
    let one_start = Instant::now();
    // повторный save того же объёма — «разогретое» пересборочное время
    let batch: Vec<Listing> = (0..chunk).map(ad).collect();
    exp.save(&batch).expect("save");
    println!(
        "  всего {total} строк за {total_time:?} ({:?}/строка); один save {chunk} строк: {:?}",
        total_time / total as u32,
        one_start.elapsed()
    );
}

fn main() {
    #[cfg(not(feature = "xlsx"))]
    println!("запускать с --features xlsx");
    #[cfg(feature = "xlsx")]
    {
        let dir = std::env::temp_dir().join(format!("avito-xlsx-bench-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for (total, chunk) in [(100usize, 100usize), (1_000, 100), (5_000, 100)] {
            let path = dir.join(format!("bench_{total}.xlsx"));
            let _ = std::fs::remove_file(&path);
            println!("=== XLSX {total} строк порциями по {chunk} ===");
            cycles(&XlsxExporter::new(&path), total, chunk);
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            println!("  размер файла: {size} Б");
        }
        // Пиковый RSS процесса целиком (VmHWM) — для сравнения режимов памяти.
        let hwm = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmHWM"))
                    .map(|l| l.to_owned())
            })
            .unwrap_or_default();
        println!("пик RSS процесса: {hwm}");
    }
}
