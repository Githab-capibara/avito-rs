//! Actix-web сервер управления: `run`, `status`, `urls`, `config`, `metrics`.
//!
//! Порт одноимённой фичи оригинала из `parser_api/` (FastAPI там) — здесь тот
//! же набор эндпоинтов и заголовок `X-Api-Key`, но на actix-web (ADR-14).
//!
//! Набор маршрутов 1:1 прежней axum-версии (ADR-14 — «byte-identical»):
//! `POST /start`, `POST /stop`, `GET /urls`, `PUT /urls`, `GET /config`,
//! `GET /metrics`, `GET /status`. Ключ проверяется экстрактором [`ApiKey`]
//! только на пишущих маршрутах (`/start`, `/stop`, `PUT /urls`); пустой
//! `api_key` в конфиге отключает проверку, как и прежде.

use std::sync::Arc;

use actix_web::dev::Payload;
use actix_web::error::ResponseError;
use actix_web::http::header::{HeaderMap, HeaderName};
use actix_web::web::{Data, Json};
use actix_web::{get, post, put, FromRequest, HttpRequest, HttpResponse, Responder};
use tokio::sync::{watch, RwLock};

/// Заголовок ключа (как в axum-версии и в оригинале).
const KEY_HEADER: HeaderName = HeaderName::from_static("x-api-key");

/// Текст ошибки доступа (как в axum-версии).
const KEY_ERROR: &str = "invalid or missing X-Api-Key";

/// Секретная строка доступа (API-ключ).
///
/// Живёт в `App` как `Data<ApiKey>`; пишущие маршруты принимают её экстрактором
/// (см. `impl FromRequest`), поэтому ручная проверка в каждом хендлере не нужна.
#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    /// Собрать ключ из `[security] api_key` конфига
    /// (пустая строка = проверка отключена).
    #[must_use]
    pub const fn new(key: String) -> Self {
        Self(key)
    }

    /// Пустой ключ = проверка отключена.
    const fn disabled() -> Self {
        Self(String::new())
    }

    /// Проверка отключена (пустой ключ в конфиге).
    const fn is_disabled(&self) -> bool {
        self.0.is_empty()
    }
}

/// Ошибка доступа: 401 + JSON-тело (порт `unauthorized()` axum-версии).
///
/// Публичный тип — требует `FromRequest::Error` (E0446), но как часть
/// контракта экстрактора [`ApiKey`]; создать может только библиотека
/// (поля нет).
#[derive(Debug)]
pub struct Unauthorized;

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(KEY_ERROR)
    }
}

impl ResponseError for Unauthorized {
    fn status_code(&self) -> actix_web::http::StatusCode {
        actix_web::http::StatusCode::UNAUTHORIZED
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::Unauthorized().json(ErrorBody { error: KEY_ERROR })
    }
}

/// `impl FromRequest for ApiKey`: провайдер ключа для пишущих маршрутов.
///
/// Ожидаемый ключ берётся из `Data<ApiKey>` (кладётся в `App` в `serve`).
/// Пустой Expected → пропускаем всех; иначе заголовок `x-api-key` должен
/// совпасть — иначе [`Unauthorized`] (401), как в axum-версии.
impl FromRequest for ApiKey {
    type Error = Unauthorized;
    type Future = std::future::Ready<Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _payload: &mut Payload) -> Self::Future {
        let expected = req.app_data::<Data<ApiKey>>();
        std::future::ready(match expected {
            None => Err(Unauthorized), // конфигурация приложения без ключа
            Some(expected) if expected.is_disabled() => Ok(ApiKey::disabled()),
            Some(expected) => {
                if key_ok(req.headers(), expected) {
                    Ok(ApiKey::disabled())
                } else {
                    Err(Unauthorized)
                }
            }
        })
    }
}

/// Состояние сервера, разделяемое с монитором.
pub struct ApiState {
    /// Живой конфиг (можно править URL через `PUT /urls`).
    cfg: RwLock<Arc<crate::dto::AppConfig>>,
    /// Метрики процесса.
    metrics: Arc<crate::observability::Metrics>,
    /// Текущее состояние.
    run_state: RwLock<crate::api::RunState>,
    /// Сигнал очереди к запуску/останову.
    signal: watch::Sender<bool>,
    /// Исходное значение сигнала (для рестарта).
    initial: watch::Receiver<bool>,
}

impl ApiState {
    /// Создать разделяемое состояние.
    #[must_use]
    pub fn new(
        cfg: Arc<crate::dto::AppConfig>,
        metrics: Arc<crate::observability::Metrics>,
    ) -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            cfg: RwLock::new(cfg),
            metrics,
            run_state: RwLock::new(crate::api::RunState::Stopped),
            signal: tx,
            initial: rx,
        }
    }

    /// Ждущий shutdown-приёмник наружу.
    ///
    /// ADR-18 group 2: сохранить как публичную поверхность библиотеки —
    /// внешний встраиватель может дожидаться shutdown-сигнала через
    /// `ApiState`, не зная про внутренний `watch::Sender`.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.initial.clone()
    }

    /// Снимок статуса.
    pub async fn status(&self) -> crate::api::StatusReport {
        let state = *self.run_state.read().await;
        let cfg = self.cfg.read().await.clone();
        crate::api::StatusReport {
            state,
            metrics: self.metrics.snapshot(),
            urls: cfg.urls.len(),
            summary: cfg.flat_for_log().into_iter().collect(),
        }
    }

    /// Сменить состояние.
    pub async fn set_state(&self, state: crate::api::RunState) {
        *self.run_state.write().await = state;
    }
}

/// Зарегистрировать маршруты в `App` (порт `router()` axum-версии).
///
/// Ключ (`Data<ApiKey>`) и состояние (`Data<ApiState>`) кладутся в `App`
/// вызывающей стороной (`serve` в `src/main.rs`).
pub fn config(cfg: &mut actix_web::web::ServiceConfig) {
    // Тело ошибки разбора JSON — в форме axum (`{"message": ...}`); текст
    // ошибки зависит от парсера фреймворка и не входил в контракт API.
    let json_errors = actix_web::web::JsonConfig::default().error_handler(|err, _req| {
        let message = err.to_string();
        actix_web::error::InternalError::from_response(
            err,
            HttpResponse::BadRequest().json(BodyError { message }),
        )
        .into()
    });
    cfg.app_data(json_errors)
        .service(start)
        .service(stop)
        .service(list_urls)
        .service(set_urls)
        .service(get_config)
        .service(get_metrics)
        .service(get_status);
}

/// Тело `{"ok": true}`.
#[derive(serde::Serialize)]
struct OkBody {
    ok: bool,
}

/// Тело `{"ok": true, "urls": N}` (ответ `PUT /urls`).
#[derive(serde::Serialize)]
struct OkUrls {
    ok: bool,
    urls: usize,
}

/// Тело ошибки разбора JSON-запроса (форма ответа axum-версии).
#[derive(serde::Serialize)]
struct BodyError {
    message: String,
}

/// Тело ошибки доступа.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct ErrorBody {
    error: &'static str,
}

/// Успех 200 с `{"ok": true}`.
fn ok() -> HttpResponse {
    HttpResponse::Ok().json(OkBody { ok: true })
}

/// Проверка ключа из заголовков (порт `key_ok` axum-версии).
fn key_ok(headers: &HeaderMap, expected: &ApiKey) -> bool {
    if expected.is_disabled() {
        return true;
    }
    headers
        .get(KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|k| k == expected.0)
}

#[post("/start")]
async fn start(state: Data<ApiState>, _key: ApiKey) -> HttpResponse {
    state.set_state(crate::api::RunState::Running).await;
    let _ = state.signal.send(false);
    ok()
}

#[post("/stop")]
async fn stop(state: Data<ApiState>, _key: ApiKey) -> HttpResponse {
    state.set_state(crate::api::RunState::Draining).await;
    let _ = state.signal.send(true);
    ok()
}

#[get("/status")]
async fn get_status(state: Data<ApiState>) -> impl Responder {
    Json(state.status().await)
}

#[get("/metrics")]
async fn get_metrics(state: Data<ApiState>) -> impl Responder {
    Json(state.metrics.snapshot())
}

#[get("/urls")]
async fn list_urls(state: Data<ApiState>) -> impl Responder {
    let cfg = state.cfg.read().await.clone();
    Json(cfg.urls.iter().map(|u| u.value.clone()).collect::<Vec<_>>())
}

#[put("/urls")]
async fn set_urls(
    state: Data<ApiState>,
    _key: ApiKey,
    Json(urls): Json<Vec<String>>,
) -> HttpResponse {
    let current = state.cfg.read().await.clone();
    let mut next = (*current).clone();
    next.urls = urls
        .into_iter()
        .map(|value| crate::dto::TrackedUrl { value })
        .collect();
    let n = next.urls.len();
    *state.cfg.write().await = Arc::new(next);
    HttpResponse::Ok().json(OkUrls { ok: true, urls: n })
}

#[get("/config")]
async fn get_config(state: Data<ApiState>) -> impl Responder {
    let cfg = state.cfg.read().await.clone();
    // безопасно: секреты не сериализуются наружу
    Json(cfg.flat_for_log())
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::http::header::HeaderValue;

    #[tokio::test]
    async fn state_transitions() {
        let cfg = Arc::new(crate::dto::AppConfig::default());
        let st = ApiState::new(cfg, Arc::new(crate::observability::Metrics::new()));
        assert_eq!(st.status().await.state, crate::api::RunState::Stopped);
        st.set_state(crate::api::RunState::Running).await;
        assert_eq!(st.status().await.state, crate::api::RunState::Running);
    }

    /// ADR-18 group 2: `subscribe` — публичный доступ к shutdown-сигналу.
    /// Внешний встраиватель дожидается остановки, не зная про `watch::Sender`.
    #[tokio::test]
    async fn subscribe_exposes_signal_and_reflects_sends() {
        let cfg = Arc::new(crate::dto::AppConfig::default());
        let st = ApiState::new(cfg, Arc::new(crate::observability::Metrics::new()));
        let rx = st.subscribe();
        assert!(!*rx.borrow(), "стартовый сигнал — false");

        let _ = st.signal.send(true);
        assert!(*rx.borrow(), "подписчик видит сигнал остановки");
    }

    #[test]
    fn empty_key_disables_gate() {
        let mut headers = HeaderMap::new();
        assert!(key_ok(&headers, &ApiKey::disabled()));
        headers.insert(KEY_HEADER, HeaderValue::from_static("nope"));
        assert!(!key_ok(&headers, &ApiKey("secret".to_owned())));
        assert!(key_ok(&headers, &ApiKey::disabled()));
    }

    #[test]
    fn matching_key_passes() {
        let mut headers = HeaderMap::new();
        headers.insert(KEY_HEADER, HeaderValue::from_static("secret"));
        assert!(key_ok(&headers, &ApiKey("secret".to_owned())));
    }

    /// ADR-14: контракт ответа экстрактора — 401 + JSON-тело, как у axum.
    #[actix_web::test]
    async fn extractor_rejects_bad_key_with_json_401() {
        use actix_web::body::to_bytes;
        use actix_web::test::TestRequest;

        let req = TestRequest::default()
            .app_data(Data::new(ApiKey("secret".to_owned())))
            .to_http_request();
        let mut payload = Payload::None;
        let unauthorized = ApiKey::from_request(&req, &mut payload)
            .await
            .err()
            .expect("без заголовка доступ закрыт");
        let resp = unauthorized.error_response();
        assert_eq!(resp.status(), actix_web::http::StatusCode::UNAUTHORIZED);
        let bytes = to_bytes(resp.into_body()).await.expect("body");
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).expect("json body");
        assert_eq!(parsed["error"], KEY_ERROR);
    }

    /// ADR-14: верный ключ (и отключённая проверка) проходят экстрактор.
    #[actix_web::test]
    async fn extractor_accepts_matching_or_disabled_key() {
        use actix_web::test::TestRequest;

        let good = TestRequest::default()
            .app_data(Data::new(ApiKey("secret".to_owned())))
            .insert_header((KEY_HEADER, "secret"))
            .to_http_request();
        let mut payload = Payload::None;
        assert!(ApiKey::from_request(&good, &mut payload).await.is_ok());

        let open = TestRequest::default()
            .app_data(Data::new(ApiKey::disabled()))
            .to_http_request();
        let mut payload = Payload::None;
        assert!(ApiKey::from_request(&open, &mut payload).await.is_ok());
    }
}
