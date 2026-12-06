//! Высокоуровневые сценарии через настоящий бинарник.
//!
//! Покрывают то, что не ловят юнит-тесты: CLI (`validate-config`, `status`),
//! feature `api` (`serve` + REST-эндпоинты).
//!
//! Мокируются только границы: боевой Авито недоступен, поэтому полный
//! пайплайн `run` проверяется отдельным e2e против локального мока
//! (`tests/e2e_mock.rs`).

use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(feature = "api")]
use std::process::Stdio;
#[cfg(feature = "api")]
use std::sync::{Mutex, OnceLock};

/// API-тесты используют реальный HTTP-сервер. Сериализуем их, чтобы
/// параллельный запуск не конкурировал за CPU и порты.
#[cfg(feature = "api")]
fn api_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Найти собранный бинарник.
///
/// Канонический источник — `CARGO_BIN_EXE_avito-rs`, который cargo выставляет
/// integration-тестам. Фолбэк ищет вверх по дереву от `current_exe()`: свежий
/// cargo (≥1.100) исполняет тест из `target/debug/build/avito-rs/<hash>/out`,
/// старая раскладка — из `target/debug/deps`; в обоих случаях настоящий бинарник
/// лежит в `target/debug/avito-rs`.
fn bin() -> PathBuf {
    if let Some(p) = option_env!("CARGO_BIN_EXE_avito-rs") {
        let cand = PathBuf::from(p);
        if cand.exists() {
            return cand;
        }
    }
    let exe = std::env::current_exe().expect("current_exe");
    for dir in exe.ancestors().skip(1) {
        let cand = dir.join("avito-rs");
        if cand.is_file() {
            return cand;
        }
    }
    panic!("avito-rs binary not found near {}", exe.display());
}

/// Записать конфиг и вернуть путь.
fn write_config(dir: &Path) -> PathBuf {
    let cfg = dir.join("it.toml");
    std::fs::write(
        &cfg,
        format!(
            "interval_sec = 1\npages_per_url = 1\ndb_path = '{}'\nurls = []\n",
            dir.join("it.db").display()
        ),
    )
    .expect("write config");
    cfg
}

/// Конфиг с API-ключом: `api_key = "it-token"` включает заголовок `x-api-key`
/// на POST/PUT-маршрутах (см. `KEY_HEADER` в `api/server.rs`).
#[cfg(feature = "api")]
fn write_config_with_key(dir: &Path) -> PathBuf {
    let cfg = dir.join("it-key.toml");
    std::fs::write(
        &cfg,
        format!(
            "interval_sec = 1\npages_per_url = 1\ndb_path = '{}'\nurls = []\n[security]\napi_key = 'it-token'\n",
            dir.join("it-key.db").display()
        ),
    )
    .expect("write config with key");
    cfg
}

#[test]
fn validate_config_ok() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = write_config(dir.path());
    let out = Command::new(bin())
        .args(["validate-config", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("config OK"), "unexpected stdout: {stdout}");
}

#[test]
fn status_ok() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = write_config(dir.path());
    let out = Command::new(bin())
        .args(["status", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("db:"));
}

#[test]
fn run_once_empty_urls_exits_nonzero() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = write_config(dir.path());
    let out = Command::new(bin())
        .args(["run", "--config"])
        .arg(&cfg)
        .arg("--once")
        .output()
        .unwrap();
    assert!(!out.status.success(), "пустой urls должен быть ошибкой");
}

#[cfg(feature = "api")]
#[test]
fn api_serve_reports_status() {
    let _guard = api_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cfg = write_config(dir.path());

    // Свободный порт: занять и сразу отпустить.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut child = Command::new(bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .arg("--bind")
        .arg(format!("127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // Ждём подъёма до 5с.
    let client = reqwest::blocking::Client::new();
    let mut ok = false;
    for _ in 0..150 {
        if let Ok(r) = client
            .get(format!("http://127.0.0.1:{port}/status"))
            .timeout(std::time::Duration::from_millis(300))
            .send()
        {
            if r.status().is_success() {
                ok = true;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(ok, "API не ответил на /status за 15с");
}

/// Контрольные команды меняют состояние, а `/metrics` сохраняет JSON-контракт.
#[cfg(feature = "api")]
#[test]
fn api_control_and_metrics_contract() {
    let _guard = api_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cfg = write_config(dir.path());

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut child = Command::new(bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .arg("--bind")
        .arg(format!("127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let client = reqwest::blocking::Client::new();
    let base = format!("http://127.0.0.1:{port}");
    let mut ready = false;
    for _ in 0..150 {
        if let Ok(response) = client
            .get(format!("{base}/status"))
            .timeout(std::time::Duration::from_millis(300))
            .send()
        {
            if response.status().is_success() {
                ready = true;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(ready, "API не ответил на /status за 15s");

    let start = client
        .post(format!("{base}/start"))
        .send()
        .expect("POST /start");
    assert!(
        start.status().is_success(),
        "POST /start: {}",
        start.status()
    );
    let running: serde_json::Value = serde_json::from_slice(
        &client
            .get(format!("{base}/status"))
            .send()
            .expect("GET /status")
            .bytes()
            .expect("status body"),
    )
    .expect("status json");
    assert_eq!(running["state"], "Running");

    let stop = client
        .post(format!("{base}/stop"))
        .send()
        .expect("POST /stop");
    assert!(stop.status().is_success(), "POST /stop: {}", stop.status());
    let draining: serde_json::Value = serde_json::from_slice(
        &client
            .get(format!("{base}/status"))
            .send()
            .expect("GET /status")
            .bytes()
            .expect("status body"),
    )
    .expect("status json");
    assert_eq!(draining["state"], "Draining");

    let metrics: serde_json::Value = serde_json::from_slice(
        &client
            .get(format!("{base}/metrics"))
            .send()
            .expect("GET /metrics")
            .bytes()
            .expect("metrics body"),
    )
    .expect("metrics json");
    for field in [
        "pages",
        "new_ads",
        "fetch_errors",
        "parse_errors",
        "notify_errors",
        "blocks",
    ] {
        assert!(
            metrics.get(field).is_some_and(serde_json::Value::is_number),
            "метрика {field} отсутствует или имеет неверный тип: {metrics}"
        );
    }

    let _ = child.kill();
    let _ = child.wait();
}

/// ADR-18: `api_key` в конфиге включает аутентификацию. Без ключа `POST /start` → 401,
/// с правильным ключом — 200. GET-маршруты остаются открытыми (только чтение).
#[cfg(feature = "api")]
#[test]
fn api_requires_key_for_write_routes() {
    let _guard = api_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cfg = write_config_with_key(dir.path());

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut child = Command::new(bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .arg("--bind")
        .arg(format!("127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let client = reqwest::blocking::Client::new();
    let base = format!("http://127.0.0.1:{port}");
    let mut ready = false;
    for _ in 0..150 {
        if let Ok(response) = client
            .get(format!("{base}/status"))
            .timeout(std::time::Duration::from_millis(300))
            .send()
        {
            if response.status().is_success() {
                ready = true;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(ready, "API не ответил на /status за 15s");

    for (method, path) in [("POST", "/start"), ("POST", "/stop"), ("PUT", "/urls")] {
        let resp = client
            .request(
                reqwest::Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{base}{path}"),
            )
            .send()
            .unwrap_or_else(|e| panic!("{method} {path} без ключа: {e}"));
        assert_eq!(
            resp.status(),
            401,
            "{method} {path} без ключа должен быть 401"
        );
    }

    let ok = client
        .post(format!("{base}/start"))
        .header("x-api-key", "it-token")
        .send()
        .expect("POST /start с ключом");
    assert!(
        ok.status().is_success(),
        "POST /start с ключом должен быть 2xx: {}",
        ok.status()
    );

    let _ = child.kill();
    let _ = child.wait();
}

/// Ошибка разбора конфига показывает строку/колонку (toml 1.x span в сообщении).
#[test]
fn validate_config_reports_line_and_column() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("bad.toml");
    std::fs::write(
        &cfg,
        "interval_sec = 60\nmax_concurrent = 5\nreq_per_min = \"текст\"\n",
    )
    .expect("write config");
    let out = Command::new(bin())
        .args(["validate-config", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(!out.status.success(), "битый конфиг должен быть ошибкой");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("line 3, column 15"),
        "ожидали позицию в stderr, получили: {stderr}"
    );
    assert!(
        stderr.contains("req_per_min") || stderr.contains("expected u32"),
        "ожидали diagnóstico по полю, получили: {stderr}"
    );
}

/// Синтаксическая ошибка TOML тоже несёт позицию.
#[test]
fn validate_config_reports_syntax_span() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("syntax.toml");
    std::fs::write(&cfg, "[app\nurls = [\n").expect("write config");
    let out = Command::new(bin())
        .args(["validate-config", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("line 1"), "ожидали позицию: {stderr}");
}

/// ADR-18 group 2: публичная поверхность библиотеки, на которую нет
/// вызовов в репозитории. Внешний потребитель тянет её по полному пути
/// `avito_rs::…`, поэтому отсутствие члена — ломающая замена.
/// Ошибка компиляции здесь и есть тест.
#[cfg(feature = "html-fallback")]
#[test]
fn library_surface_v2_html_reachable_by_full_path() {
    assert_eq!(
        avito_rs::extractors::v2_html::V2HtmlExtractor::decode_string("tab\\there"),
        Some("tab\there".to_owned()),
        "decode_string доступен по полному пути библиотеки"
    );
}

#[cfg(feature = "api")]
#[test]
fn library_surface_api_state_subscribe_reachable_by_full_path() {
    let st = avito_rs::api::server::ApiState::new(
        std::sync::Arc::new(avito_rs::dto::AppConfig::default()),
        std::sync::Arc::new(avito_rs::observability::Metrics::new()),
    );
    let rx: tokio::sync::watch::Receiver<bool> = avito_rs::api::server::ApiState::subscribe(&st);
    assert!(!*rx.borrow(), "стартовый сигнал — false");
}
