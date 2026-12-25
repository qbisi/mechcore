//! HTTP REST API routes wrapping [`crate::service::WorkbenchService`].

use std::{path::PathBuf, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::{
    compression::CompressionLayer,
    cors::{Any, CorsLayer},
    services::{ServeDir, ServeFile},
};

use crate::{
    embedded,
    error::{ErrorKind, WorkbenchError},
    rpc_client::TimelineView,
    service::WorkbenchService,
};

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

struct ApiError(WorkbenchError);

impl From<WorkbenchError> for ApiError {
    fn from(value: WorkbenchError) -> Self {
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

async fn health(State(svc): State<Arc<WorkbenchService>>) -> Result<Json<Value>, ApiError> {
    let caps = tokio::task::spawn_blocking(move || svc.capabilities())
        .await
        .map_err(|err| WorkbenchError::failed(format!("health worker panicked: {err}")))??;
    Ok(Json(json!({
        "status": "ok",
        "mode": caps.mode,
        "game_build": caps.game_build,
        "pack_id": caps.pack_id,
        "pack_version": caps.pack_version,
        "fingerprint": caps.fingerprint,
    })))
}

async fn capabilities(State(svc): State<Arc<WorkbenchService>>) -> Result<Response, ApiError> {
    let caps = tokio::task::spawn_blocking(move || svc.capabilities())
        .await
        .map_err(|err| WorkbenchError::failed(format!("capabilities worker panicked: {err}")))??;
    Ok(Json(caps).into_response())
}

async fn catalog(State(svc): State<Arc<WorkbenchService>>) -> Result<Json<Value>, ApiError> {
    let value = tokio::task::spawn_blocking(move || svc.catalog_json())
        .await
        .map_err(|err| WorkbenchError::failed(format!("catalog worker panicked: {err}")))??;
    Ok(Json(value))
}

async fn assets(State(svc): State<Arc<WorkbenchService>>) -> Result<Json<Option<Value>>, ApiError> {
    Ok(Json(svc.assets_json()?))
}

async fn get_pack_asset_file(
    State(svc): State<Arc<WorkbenchService>>,
    Path((pack_id, rel_path)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let (bytes, content_type) =
        tokio::task::spawn_blocking(move || svc.read_pack_asset(&pack_id, &rel_path))
            .await
            .map_err(|err| WorkbenchError::failed(format!("asset worker panicked: {err}")))??;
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
        .map_err(|err| WorkbenchError::failed(format!("session worker panicked: {err}")))??;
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
        .map_err(|err| WorkbenchError::failed(format!("session worker panicked: {err}")))??;
    Ok((StatusCode::CREATED, Json(json!(summary))))
}

async fn get_session(
    State(svc): State<Arc<WorkbenchService>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let summary = svc
        .session_summary(&id)
        .ok_or_else(|| WorkbenchError::refused(format!("session {id:?} does not exist")))?;
    Ok(Json(json!(summary)))
}

async fn close_session(
    State(svc): State<Arc<WorkbenchService>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if svc.close_session(&id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(WorkbenchError::refused(format!("session {id:?} does not exist")).into())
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
            .map_err(|err| WorkbenchError::failed(format!("timeline worker panicked: {err}")))??;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tower::ServiceExt as _;

    use crate::{
        library::LibraryRoot,
        rpc_client::{
            RpcBackend, RpcCapabilities, RpcEngineInfo, RpcPackInfo, RpcTimelineResponse,
        },
        service::WorkbenchConfig,
    };

    pub(crate) struct MockRpcBackend {
        pub generation: AtomicU64,
        pub timeline_calls: AtomicU64,
    }

    impl MockRpcBackend {
        pub(crate) fn new() -> Self {
            Self {
                generation: AtomicU64::new(1),
                timeline_calls: AtomicU64::new(0),
            }
        }
    }

    impl RpcBackend for MockRpcBackend {
        fn engine_info(&self) -> crate::error::Result<(u64, RpcEngineInfo)> {
            Ok((
                self.generation.load(Ordering::Relaxed),
                RpcEngineInfo {
                    protocol: "mechcore-rpc".to_owned(),
                    version: "0.1.0".to_owned(),
                    game_build: "1.0.0".to_owned(),
                    pack: RpcPackInfo {
                        id: "reference".to_owned(),
                        version: "1.0.0".to_owned(),
                        compat_build: "1.0.0".to_owned(),
                        fingerprint: "mock-fingerprint".to_owned(),
                        behavior_machines: vec![],
                    },
                    parallel: 2,
                    capabilities: RpcCapabilities {
                        methods: vec![
                            "catalog".to_owned(),
                            "assets".to_owned(),
                            "convert".to_owned(),
                            "act".to_owned(),
                            "simulate".to_owned(),
                            "timeline".to_owned(),
                        ],
                        has_assets: true,
                    },
                },
            ))
        }

        fn catalog(&self) -> crate::error::Result<(u64, Value)> {
            Ok((
                self.generation.load(Ordering::Relaxed),
                json!({ "schema_version": 1, "build": "1.0.0", "units": {} }),
            ))
        }

        fn assets_manifest(&self) -> crate::error::Result<(u64, Option<Value>)> {
            Ok((
                self.generation.load(Ordering::Relaxed),
                Some(json!({
                    "manifest": {
                        "schema_version": 1,
                        "i18n": {
                            "en": { "pack_id": "reference", "path": "assets/i18n/en.json" }
                        }
                    },
                    "i18n": {
                        "en": {
                            "units": {
                                "sniper": { "name": "Sniper" }
                            }
                        }
                    }
                })),
            ))
        }

        fn read_asset_file(&self, pack_id: &str, rel_path: &str) -> crate::error::Result<Vec<u8>> {
            if pack_id == "reference" && rel_path == "assets/i18n/en.json" {
                Ok(br#"{"units":{"sniper":{"name":"Sniper"}}}"#.to_vec())
            } else {
                Err(WorkbenchError::refused(format!(
                    "asset {rel_path:?} is not declared for pack {pack_id:?}"
                )))
            }
        }

        fn convert(&self, _input: &str, to: &str, _expanded: bool) -> crate::error::Result<Value> {
            match to {
                "layout" => Ok(json!({
                    "source_kind": "layout",
                    "layout": { "kind": "layout", "round": 1, "seed": 4242 }
                })),
                "match" => Ok(json!({
                    "source_kind": "match",
                    "match": {
                        "header": { "kind": "match", "seed": 42 },
                        "opening_state": null,
                        "opening": null,
                        "rounds": [
                            {
                                "round": 1,
                                "state": { "kind": "state", "round": 1, "blue": { "reactor_core": 3000 }, "red": { "reactor_core": 3000 } },
                                "actions": { "kind": "action", "round": 1, "blue": [], "red": [] }
                            },
                            {
                                "round": 2,
                                "state": { "kind": "state", "round": 2, "blue": { "reactor_core": 2500 }, "red": { "reactor_core": 2500 } },
                                "actions": { "kind": "action", "round": 2, "blue": [{ "type": "concede" }], "red": [] }
                            }
                        ],
                        "result": null
                    }
                })),
                other => Err(WorkbenchError::usage(format!("unsupported to {other}"))),
            }
        }

        fn timeline(
            &self,
            _context: &Value,
            _actions: Option<&Value>,
            seed: Option<i32>,
            view: TimelineView,
        ) -> crate::error::Result<(u64, RpcTimelineResponse)> {
            self.timeline_calls.fetch_add(1, Ordering::Relaxed);
            let generation = self.generation.load(Ordering::Relaxed);
            let events = if view == TimelineView::Full {
                json!([{ "tick": 1, "kind": "buff_applied" }])
            } else {
                json!([])
            };
            let timeline_json = serde_json::to_vec(&json!({
                "schema": "mechcore.timeline",
                "schema_version": 2,
                "round": 1,
                "ticks": 25,
                "ticks_per_second": 20,
                "cores": [{ "seat": "blue", "begin": 1 }, { "seat": "red", "begin": 1 }],
                "events": events,
            }))
            .unwrap();
            Ok((
                generation,
                RpcTimelineResponse {
                    round: 1,
                    ticks: 25,
                    seed: Some(seed.unwrap_or(4242)),
                    seed_source: Some("layout".to_owned()),
                    warnings: Vec::new(),
                    timeline_json,
                },
            ))
        }
    }

    async fn read_json(resp: Response) -> (StatusCode, Value) {
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    }

    async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
        read_json(
            app.clone()
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap(),
        )
        .await
    }

    async fn post_json(app: &Router, uri: &str, body: &'static str) -> (StatusCode, Value) {
        read_json(
            app.clone()
                .oneshot(
                    Request::post(uri)
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await
    }

    #[tokio::test]
    async fn health_library_session_and_hot_generation_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sample.yaml"), "kind: layout\nround: 1\n").unwrap();
        std::fs::write(dir.path().join("ignored.grbr"), b"binary").unwrap();

        let mock = Arc::new(MockRpcBackend::new());
        let service = Arc::new(WorkbenchService::new(WorkbenchConfig {
            rpc: Arc::clone(&mock) as Arc<dyn RpcBackend>,
            library_roots: vec![LibraryRoot::open(dir.path(), Some("samples".into())).unwrap()],
            max_sessions: 4,
        }));
        let app = router(service, None);

        let (status, health) = get_json(&app, "/api/health").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(health["status"], "ok");
        assert_eq!(health["fingerprint"], "mock-fingerprint");

        let (status, library) = get_json(&app, "/api/library").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(library["total"], 1);
        assert_eq!(library["entries"][0]["id"], "samples/sample.yaml");

        let (status, opened) = post_json(
            &app,
            "/api/sessions/path",
            r#"{"path":"samples/sample.yaml"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let session_id = opened["id"].as_str().unwrap();

        let round_uri = format!("/api/sessions/{session_id}/rounds/0");
        let (status, round) = get_json(&app, &round_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(round["round"], 1);
        assert_eq!(round["timeline"]["ticks"], 25);

        let calls_before = mock.timeline_calls.load(Ordering::Relaxed);
        let (status, _) = get_json(&app, &round_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mock.timeline_calls.load(Ordering::Relaxed), calls_before);

        // Simulating a rebuilt `mechcore` binary bumps generation and invalidates cache.
        mock.generation.store(2, Ordering::Relaxed);
        let (status, _) = get_json(&app, &round_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            mock.timeline_calls.load(Ordering::Relaxed),
            calls_before + 1
        );

        let (status, err) = post_json(
            &app,
            "/api/sessions/path",
            r#"{"path":"samples/../secret.yaml"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err["error"]["kind"], "refused");
    }

    #[tokio::test]
    async fn assets_endpoints_serve_manifest_files_and_refuse_traversal() {
        let mock = Arc::new(MockRpcBackend::new());
        let service = Arc::new(WorkbenchService::new(WorkbenchConfig {
            rpc: mock,
            library_roots: Vec::new(),
            max_sessions: 4,
        }));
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
