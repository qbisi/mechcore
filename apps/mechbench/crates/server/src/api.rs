//! HTTP REST API routes wrapping [`mechbench_core::WorkbenchService`].

use std::{path::PathBuf, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use mechbench_core::{WorkbenchService, session::TimelineView};
use mechcore_engine::{Error, ErrorKind};
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::{
    compression::CompressionLayer,
    cors::{Any, CorsLayer},
    services::{ServeDir, ServeFile},
};

use crate::embedded;

const MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_LIBRARY_LIMIT: usize = 2000;

/// Static frontend hosting source for [`router`].
#[derive(Clone, Debug)]
pub enum StaticSource {
    /// Serve frontend assets compiled directly into the `mechbench` binary.
    Embedded,
    /// Serve built frontend assets from a local directory on disk.
    Dir(PathBuf),
}

/// Builds the complete Axum router for `/api/*` and optional static SPA files.
pub fn router(service: Arc<WorkbenchService>, static_source: Option<StaticSource>) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/capabilities", get(capabilities))
        .route("/catalog", get(catalog))
        .route("/assets", get(assets))
        .route("/assets/files/{pack_id}/{*path}", get(get_pack_asset_file))
        .route("/library", get(list_library))
        .route("/sessions", get(list_sessions).post(open_bytes))
        .route("/sessions/path", post(open_library_path))
        .route("/sessions/{id}", get(get_session).delete(close_session))
        .route("/sessions/{id}/rounds/{index}", get(get_round_timeline))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
        .with_state(service);

    let mut app = Router::new()
        .nest("/api", api)
        .layer(CompressionLayer::new())
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        );

    match static_source {
        Some(StaticSource::Embedded) => {
            app = app.fallback(embedded::serve_embedded);
        }
        Some(StaticSource::Dir(dir)) => {
            let index = dir.join("index.html");
            app = app.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)));
        }
        None => {}
    }
    app
}

struct ApiError(Error);

impl From<Error> for ApiError {
    fn from(value: Error) -> Self {
        Self(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (kind, reason, sites, details) = self.0.into_parts();
        let status = match kind {
            ErrorKind::Usage => StatusCode::BAD_REQUEST,
            ErrorKind::Refused => StatusCode::UNPROCESSABLE_ENTITY,
            ErrorKind::Cancelled => StatusCode::REQUEST_TIMEOUT,
            ErrorKind::Failed => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let mut body = json!({
            "error": {
                "kind": kind.name(),
                "reason": reason,
            }
        });
        if !sites.is_empty() {
            body["error"]["sites"] = json!(sites);
        }
        if let Some(details) = details {
            body["error"]["details"] = details;
        }
        (status, Json(body)).into_response()
    }
}

async fn health(State(svc): State<Arc<WorkbenchService>>) -> Json<Value> {
    let caps = svc.capabilities();
    Json(json!({
        "status": "ok",
        "mode": caps.mode,
        "game_build": caps.game_build,
        "pack_id": caps.pack_id,
        "pack_version": caps.pack_version,
        "fingerprint": caps.fingerprint,
    }))
}

async fn capabilities(State(svc): State<Arc<WorkbenchService>>) -> impl IntoResponse {
    Json(svc.capabilities())
}

async fn catalog(State(svc): State<Arc<WorkbenchService>>) -> Result<Json<Value>, ApiError> {
    let value = svc.catalog_json()?.clone();
    Ok(Json(value))
}

async fn assets(State(svc): State<Arc<WorkbenchService>>) -> Result<Json<Option<Value>>, ApiError> {
    Ok(Json(svc.assets_json()?.cloned()))
}

async fn get_pack_asset_file(
    State(svc): State<Arc<WorkbenchService>>,
    Path((pack_id, rel_path)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let (bytes, content_type) =
        tokio::task::spawn_blocking(move || svc.read_pack_asset(&pack_id, &rel_path))
            .await
            .map_err(|err| Error::failed(format!("asset worker panicked: {err}")))??;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
struct LibraryQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    q: Option<String>,
}

async fn list_library(
    State(svc): State<Arc<WorkbenchService>>,
    Query(query): Query<LibraryQuery>,
) -> Json<Value> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_LIBRARY_LIMIT)
        .clamp(1, 10_000);
    let entries = svc.list_library(query.q.as_deref(), limit);
    Json(json!({
        "entries": entries,
        "total": entries.len(),
    }))
}

async fn list_sessions(State(svc): State<Arc<WorkbenchService>>) -> Json<Value> {
    let sessions = svc.list_sessions();
    Json(json!({ "sessions": sessions }))
}

#[derive(Deserialize)]
struct OpenBytesQuery {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    seed: Option<i32>,
}

async fn open_bytes(
    State(svc): State<Arc<WorkbenchService>>,
    Query(query): Query<OpenBytesQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = query
        .name
        .or_else(|| {
            headers
                .get("x-mechbench-name")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| "uploaded.yaml".to_owned());
    let seed = query.seed;
    let summary = tokio::task::spawn_blocking(move || svc.open_bytes(&name, &body, seed))
        .await
        .map_err(|err| Error::failed(format!("session worker panicked: {err}")))??;
    Ok((StatusCode::CREATED, Json(json!(summary))))
}

#[derive(Deserialize)]
struct OpenPathBody {
    path: String,
    #[serde(default)]
    seed: Option<i32>,
}

async fn open_library_path(
    State(svc): State<Arc<WorkbenchService>>,
    Json(req): Json<OpenPathBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let summary = tokio::task::spawn_blocking(move || svc.open_library_entry(&req.path, req.seed))
        .await
        .map_err(|err| Error::failed(format!("session worker panicked: {err}")))??;
    Ok((StatusCode::CREATED, Json(json!(summary))))
}

async fn get_session(
    State(svc): State<Arc<WorkbenchService>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = svc
        .session_summary(&id)
        .ok_or_else(|| Error::refused(format!("session {id:?} does not exist")))?;
    Ok(Json(json!(summary)))
}

async fn close_session(
    State(svc): State<Arc<WorkbenchService>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if svc.close_session(&id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Error::refused(format!("session {id:?} does not exist")).into())
    }
}

#[derive(Deserialize)]
struct RoundTimelineQuery {
    #[serde(default)]
    view: TimelineView,
}

async fn get_round_timeline(
    State(svc): State<Arc<WorkbenchService>>,
    Path((id, index)): Path<(String, usize)>,
    Query(query): Query<RoundTimelineQuery>,
) -> Result<Response, ApiError> {
    let bytes =
        tokio::task::spawn_blocking(move || svc.get_round_timeline_json(&id, index, query.view))
            .await
            .map_err(|err| Error::failed(format!("timeline worker panicked: {err}")))??;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt as _;
    use mechbench_core::{HostMode, WorkbenchConfig, library::LibraryRoot};
    use mechcore_engine::MechEngine;
    use std::path::Path;
    use tower::ServiceExt as _;

    fn test_engine() -> Arc<MechEngine> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../packs/reference");
        Arc::new(MechEngine::load_pack(dir).expect("reference pack loads"))
    }

    async fn read_json(resp: Response) -> (StatusCode, Value) {
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    }

    #[tokio::test]
    async fn health_library_and_session_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let layout_path = dir.path().join("sample.yaml");
        std::fs::write(
            &layout_path,
            "kind: layout\nround: 1\nseed: 4242\nblue:\n  units:\n  - {name: sniper, index: 0, position: {x: 0, y: -120}}\nred:\n  units:\n  - {name: trooper, index: 0, position: {x: 5, y: -120}}\n",
        )
        .unwrap();

        let service = Arc::new(WorkbenchService::new(WorkbenchConfig {
            mode: HostMode::Http,
            engine: test_engine(),
            library_roots: vec![LibraryRoot::open(dir.path(), Some("samples".into())).unwrap()],
            max_sessions: 4,
        }));
        let app = router(service, None);

        let (status, health) = read_json(
            app.clone()
                .oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(health["status"], "ok");

        let (status, library) = read_json(
            app.clone()
                .oneshot(Request::get("/api/library").body(Body::empty()).unwrap())
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(library["total"], 1);
        assert_eq!(library["entries"][0]["id"], "samples/sample.yaml");

        let (status, opened) = read_json(
            app.clone()
                .oneshot(
                    Request::post("/api/sessions/path")
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"path":"samples/sample.yaml"}"#))
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let session_id = opened["id"].as_str().unwrap();

        let (status, round) = read_json(
            app.clone()
                .oneshot(
                    Request::get(format!("/api/sessions/{session_id}/rounds/0"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(round["round"], 1);
        assert!(round["timeline"]["ticks"].as_u64().unwrap() > 0);
        assert_eq!(round["timeline"]["cores"][0]["begin"], 1);

        // Path traversal must be refused with 422.
        let (status, err) = read_json(
            app.oneshot(
                Request::post("/api/sessions/path")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"path":"samples/../secret.yaml"}"#))
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err["error"]["kind"], "refused");
    }

    #[tokio::test]
    async fn full_view_gzip_and_library_query_filter() {
        let dir = tempfile::tempdir().unwrap();
        let sample = "kind: layout\nround: 1\nseed: 4242\nblue:\n  units:\n  - {name: sniper, index: 0, position: {x: 0, y: -120}}\nred:\n  units:\n  - {name: trooper, index: 0, position: {x: 5, y: -120}}\n";
        std::fs::write(dir.path().join("alpha.yaml"), sample).unwrap();
        std::fs::write(dir.path().join("zeta.yaml"), sample).unwrap();

        let service = Arc::new(WorkbenchService::new(WorkbenchConfig {
            mode: HostMode::Http,
            engine: test_engine(),
            library_roots: vec![LibraryRoot::open(dir.path(), Some("samples".into())).unwrap()],
            max_sessions: 4,
        }));
        let app = router(service, None);

        // `?q=` filters before enforcing `limit=1`.
        let (status, filtered) = read_json(
            app.clone()
                .oneshot(
                    Request::get("/api/library?q=ZETA&limit=1")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["entries"][0]["id"], "samples/zeta.yaml");

        let (status, opened) = read_json(
            app.clone()
                .oneshot(
                    Request::post("/api/sessions/path")
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"path":"samples/zeta.yaml"}"#))
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let session_id = opened["id"].as_str().unwrap();

        // `?view=full` returns the lossless timeline and honors gzip compression.
        let full_resp = app
            .oneshot(
                Request::get(format!("/api/sessions/{session_id}/rounds/0?view=full"))
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(full_resp.status(), StatusCode::OK);
        assert_eq!(
            full_resp
                .headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
    }

    #[tokio::test]
    async fn embedded_static_serves_index_stage_and_404_missing_assets() {
        if !embedded::is_available() {
            return;
        }
        let service = Arc::new(WorkbenchService::new(WorkbenchConfig::with_engine(
            HostMode::Http,
            test_engine(),
        )));
        let app = router(service, Some(StaticSource::Embedded));

        let root = app
            .clone()
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(root.status(), StatusCode::OK);
        assert_eq!(
            root.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );

        let stage = app
            .clone()
            .oneshot(
                Request::get("/player-stage.html")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stage.status(), StatusCode::OK);

        let missing = app
            .oneshot(Request::get("/missing.js").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn assets_endpoints_serve_manifest_files_and_refuse_traversal() {
        let service = Arc::new(WorkbenchService::new(WorkbenchConfig::with_engine(
            HostMode::Http,
            test_engine(),
        )));
        let app = router(service, None);

        let (status, payload) = read_json(
            app.clone()
                .oneshot(Request::get("/api/assets").body(Body::empty()).unwrap())
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["manifest"]["schema_version"], 1);
        assert_eq!(payload["i18n"]["en"]["units"]["sniper"]["name"], "Sniper");

        let file_resp = app
            .clone()
            .oneshot(
                Request::get("/api/assets/files/reference/assets/i18n/en.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(file_resp.status(), StatusCode::OK);
        assert_eq!(
            file_resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8")
        );

        let (status, err) = read_json(
            app.oneshot(
                Request::get("/api/assets/files/reference/pack.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err["error"]["kind"], "refused");
    }
}
