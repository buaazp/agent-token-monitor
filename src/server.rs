use crate::engine::TelemetryEngine;
use crate::pricing::fetch_openrouter_models;
use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::Arc;

pub const INDEX_HTML: &str = include_str!("../web/index.html");

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default = "default_source")]
    pub source: String,
    pub start: Option<String>,
    pub end: Option<String>,
    pub tz: Option<String>,
    pub refresh: Option<bool>,
}

fn default_preset() -> String {
    "last_7d".to_string()
}

fn default_source() -> String {
    "all".to_string()
}

fn parse_tz(tz: Option<&str>) -> Option<f64> {
    let s = tz?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("local") {
        return None;
    }
    s.parse::<f64>().ok()
}

pub fn build_router(engine: Arc<TelemetryEngine>) -> Router {
    Router::new()
        .route("/", get(get_index))
        .route("/index.html", get(get_index))
        .route("/api/health", get(get_health))
        .route("/api/stats", get(get_stats))
        .route("/api/sources", get(get_sources))
        .route("/api/export.csv", get(get_export_csv))
        .route("/api/pricing/sync", post(post_pricing_sync))
        .route("/api/fx", get(get_fx))
        .route("/api/fx/refresh", post(post_fx_refresh))
        .with_state(engine)
}

async fn get_index() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Html(INDEX_HTML),
    )
}

async fn get_health() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Json(serde_json::json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION")
        })),
    )
}

async fn get_stats(
    State(engine): State<Arc<TelemetryEngine>>,
    Query(q): Query<StatsQuery>,
) -> impl IntoResponse {
    let tz = parse_tz(q.tz.as_deref());
    let should_refresh = q.refresh.unwrap_or(true);
    let eng = Arc::clone(&engine);
    let payload = tokio::task::spawn_blocking(move || {
        eng.compute_payload(
            &q.preset,
            &q.source,
            q.start.as_deref(),
            q.end.as_deref(),
            tz,
            should_refresh,
        )
    })
    .await
    .unwrap_or_else(|_| engine.compute_payload("last_7d", "all", None, None, None, false));

    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Json(payload),
    )
}

async fn get_sources(State(engine): State<Arc<TelemetryEngine>>) -> impl IntoResponse {
    let eng = Arc::clone(&engine);
    let payload = tokio::task::spawn_blocking(move || {
        eng.compute_payload("all_time", "all", None, None, None, true)
    })
    .await
    .unwrap();
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Json(payload.meta.sources),
    )
}

async fn get_export_csv(
    State(engine): State<Arc<TelemetryEngine>>,
    Query(q): Query<StatsQuery>,
) -> Response {
    let tz = parse_tz(q.tz.as_deref());
    let eng = Arc::clone(&engine);
    let csv_bytes = tokio::task::spawn_blocking(move || {
        let payload = eng.compute_payload(
            &q.preset,
            &q.source,
            q.start.as_deref(),
            q.end.as_deref(),
            tz,
            true,
        );
        crate::engine::build_csv(&payload)
    })
    .await
    .unwrap_or_default();

    let mut resp = Response::new(axum::body::Body::from(csv_bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"agent_token_report.csv\""),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    resp
}

async fn post_pricing_sync(State(engine): State<Arc<TelemetryEngine>>) -> impl IntoResponse {
    match fetch_openrouter_models().await {
        Ok(json) => match engine.apply_openrouter_pricing(&json) {
            Ok(res) => (
                StatusCode::OK,
                [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
                Json(serde_json::to_value(res).unwrap()),
            ),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            ),
        },
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn get_fx(State(engine): State<Arc<TelemetryEngine>>) -> impl IntoResponse {
    let status = engine.fx_status();
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Json(status),
    )
}

async fn post_fx_refresh(State(engine): State<Arc<TelemetryEngine>>) -> impl IntoResponse {
    match crate::fx::fetch_live_usd_cny().await {
        Ok((source, rate, date)) => match engine.apply_fx_rate(source, rate, date) {
            Ok(res) => (
                StatusCode::OK,
                [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
                Json(serde_json::to_value(res).unwrap()),
            ),
            Err(e) => {
                let err_msg = e.to_string();
                let st = engine.record_fx_error(&err_msg);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
                    Json(serde_json::json!({
                        "ok": false,
                        "updated": false,
                        "error": err_msg,
                        "source": st.source,
                        "rate": st.rate,
                        "date": st.date,
                        "fetched_at": st.fetched_at,
                        "last_error": st.last_error,
                    })),
                )
            }
        },
        Err(e) => {
            let err_msg = e.to_string();
            let st = engine.record_fx_error(&err_msg);
            (
                StatusCode::BAD_GATEWAY,
                [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
                Json(serde_json::json!({
                    "ok": false,
                    "updated": false,
                    "error": err_msg,
                    "source": st.source,
                    "rate": st.rate,
                    "date": st.date,
                    "fetched_at": st.fetched_at,
                    "last_error": st.last_error,
                })),
            )
        }
    }
}

pub async fn run_server(engine: Arc<TelemetryEngine>, host: &str, port: u16) -> anyhow::Result<()> {
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;

    // Warm up cache asynchronously so /api/health and / respond immediately on startup.
    let bg_engine = Arc::clone(&engine);
    tokio::task::spawn_blocking(move || {
        bg_engine.refresh_snapshot();
    });

    println!("Agent Token Monitor listening on http://{addr}",);
    let app = build_router(engine);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::DiscoveryConfig;
    use tempfile::TempDir;

    #[tokio::test]
    async fn http_endpoints_smoke_test() {
        let tmp = TempDir::new().unwrap();
        let engine = Arc::new(
            TelemetryEngine::new(
                DiscoveryConfig::empty(),
                None,
                tmp.path().join("pricing.json"),
                tmp.path().join("or.json"),
                tmp.path().join("fx.json"),
            )
            .unwrap(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(engine);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let h = client
            .get(format!("http://{addr}/api/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(h.status(), 200);
        let hjson: serde_json::Value = h.json().await.unwrap();
        assert_eq!(hjson["ok"], true);

        let st = client
            .get(format!("http://{addr}/api/stats?preset=today&source=all"))
            .send()
            .await
            .unwrap();
        assert_eq!(st.status(), 200);
        let sjson: serde_json::Value = st.json().await.unwrap();
        assert_eq!(sjson["meta"]["preset"], "today");

        let csv = client
            .get(format!("http://{addr}/api/export.csv?preset=today"))
            .send()
            .await
            .unwrap();
        assert_eq!(csv.status(), 200);
        assert!(csv.text().await.unwrap().contains("统计区间"));

        let fx = client
            .get(format!("http://{addr}/api/fx"))
            .send()
            .await
            .unwrap();
        assert_eq!(fx.status(), 200);
        let fx_json: serde_json::Value = fx.json().await.unwrap();
        assert!(fx_json["rate"].as_f64().unwrap_or(0.0) > 0.0);

        handle.abort();
    }
}
