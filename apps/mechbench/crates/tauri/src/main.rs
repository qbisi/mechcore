//! Standalone Tauri v2 desktop shell for Mechbench (`mechbench-tauri`).
//!
//! Embeds the built React frontend directly into the native application bundle
//! and routes all engine, session, library, and native OS file/folder picker
//! calls straight to in-process [`mechbench_core::WorkbenchService`] with zero
//! localhost HTTP ports.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{env, path::PathBuf, sync::Arc};

use mechbench_core::{
    ActRequest, AdvanceRequest, HostCapabilities, HostMode, WorkbenchConfig, WorkbenchService,
    library::{LibraryEntry, LibraryRoot},
    session::{SessionSummary, TimelineView},
};
use mechcore_engine::Error;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, State, ipc::Response};
use tauri_plugin_dialog::DialogExt as _;

const DEFAULT_LIBRARY_LIMIT: usize = 2000;

struct AppState {
    service: Arc<WorkbenchService>,
}

#[derive(Debug, Serialize)]
struct TauriError {
    kind: &'static str,
    reason: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sites: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
}

impl From<Error> for TauriError {
    fn from(error: Error) -> Self {
        let (kind, reason, sites, details) = error.into_parts();
        Self {
            kind: kind.name(),
            reason,
            sites,
            details,
        }
    }
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
fn get_capabilities(state: State<'_, AppState>) -> HostCapabilities {
    state.service.capabilities()
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
fn get_catalog(state: State<'_, AppState>) -> Result<Value, TauriError> {
    Ok(state.service.catalog_json()?.clone())
}

#[tauri::command]
async fn list_library(
    state: State<'_, AppState>,
    query: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<LibraryEntry>, TauriError> {
    let svc = Arc::clone(&state.service);
    let capped = limit.unwrap_or(DEFAULT_LIBRARY_LIMIT).clamp(1, 10_000);
    tauri::async_runtime::spawn_blocking(move || svc.list_library(query.as_deref(), capped))
        .await
        .map_err(|err| Error::failed(format!("library worker panicked: {err}")).into())
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
fn list_sessions(state: State<'_, AppState>) -> Vec<SessionSummary> {
    state.service.list_sessions()
}

#[tauri::command]
async fn open_document_bytes(
    state: State<'_, AppState>,
    name: String,
    bytes: Vec<u8>,
    seed: Option<i32>,
) -> Result<SessionSummary, TauriError> {
    let svc = Arc::clone(&state.service);
    tauri::async_runtime::spawn_blocking(move || svc.open_bytes(&name, &bytes, seed))
        .await
        .map_err(|err| Error::failed(format!("session worker panicked: {err}")))?
        .map_err(Into::into)
}

#[tauri::command]
async fn open_library_path(
    state: State<'_, AppState>,
    path: String,
    seed: Option<i32>,
) -> Result<SessionSummary, TauriError> {
    let svc = Arc::clone(&state.service);
    tauri::async_runtime::spawn_blocking(move || svc.open_library_entry(&path, seed))
        .await
        .map_err(|err| Error::failed(format!("session worker panicked: {err}")))?
        .map_err(Into::into)
}

/// Opens a native OS multi-file picker and loads selected replay files directly
/// from disk without copying file bytes across IPC.
#[tauri::command]
async fn open_native_files(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<SessionSummary>, TauriError> {
    let svc = Arc::clone(&state.service);
    tauri::async_runtime::spawn_blocking(move || -> mechcore_engine::Result<Vec<SessionSummary>> {
        let Some(picked) = app
            .dialog()
            .file()
            .add_filter("Mechabellum Replays", &["yaml", "yml", "grbr", "mcfr"])
            .blocking_pick_files()
        else {
            return Ok(Vec::new());
        };
        let mut opened = Vec::with_capacity(picked.len());
        for file_path in picked {
            let path = file_path.into_path().map_err(|err| {
                Error::refused(format!("selected path is not a local file: {err}"))
            })?;
            opened.push(svc.open_local_path(&path, None)?);
        }
        Ok(opened)
    })
    .await
    .map_err(|err| Error::failed(format!("file picker worker panicked: {err}")))?
    .map_err(Into::into)
}

/// Opens a native OS folder picker and mounts the chosen directory as the
/// desktop workbench's local replay search root.
#[tauri::command]
async fn choose_library_dir(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<HostCapabilities>, TauriError> {
    let svc = Arc::clone(&state.service);
    tauri::async_runtime::spawn_blocking(
        move || -> mechcore_engine::Result<Option<HostCapabilities>> {
            let Some(picked) = app.dialog().file().blocking_pick_folder() else {
                return Ok(None);
            };
            let path = picked.into_path().map_err(|err| {
                Error::refused(format!("selected folder is not a local directory: {err}"))
            })?;
            let root = LibraryRoot::open(path, None)?;
            svc.set_library_roots(vec![root]);
            Ok(Some(svc.capabilities()))
        },
    )
    .await
    .map_err(|err| Error::failed(format!("folder picker worker panicked: {err}")))?
    .map_err(Into::into)
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
fn get_session(state: State<'_, AppState>, session_id: &str) -> Result<SessionSummary, TauriError> {
    state
        .service
        .session_summary(session_id)
        .ok_or_else(|| Error::refused(format!("session {session_id:?} does not exist")).into())
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
fn close_session(state: State<'_, AppState>, session_id: &str) -> Result<(), TauriError> {
    if state.service.close_session(session_id) {
        Ok(())
    } else {
        Err(Error::refused(format!("session {session_id:?} does not exist")).into())
    }
}

/// Returns a pre-serialized timeline payload as raw binary IPC bytes so large
/// rounds skip intermediate `serde_json::Value` DOM reconstruction.
#[tauri::command]
async fn get_round_timeline(
    state: State<'_, AppState>,
    session_id: String,
    round_index: usize,
    view: Option<TimelineView>,
) -> Result<Response, TauriError> {
    let svc = Arc::clone(&state.service);
    let view = view.unwrap_or_default();
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        svc.get_round_timeline_json(&session_id, round_index, view)
    })
    .await
    .map_err(|err| Error::failed(format!("timeline worker panicked: {err}")))??;
    Ok(Response::new(bytes))
}

#[tauri::command]
async fn engine_act(state: State<'_, AppState>, request: ActRequest) -> Result<Value, TauriError> {
    let svc = Arc::clone(&state.service);
    tauri::async_runtime::spawn_blocking(move || svc.act(&request))
        .await
        .map_err(|err| Error::failed(format!("act worker panicked: {err}")))?
        .map_err(Into::into)
}

#[tauri::command]
async fn engine_preview(state: State<'_, AppState>, layout: Value) -> Result<Value, TauriError> {
    let svc = Arc::clone(&state.service);
    tauri::async_runtime::spawn_blocking(move || svc.preview_layout_json(&layout))
        .await
        .map_err(|err| Error::failed(format!("preview worker panicked: {err}")))?
        .map_err(Into::into)
}

#[tauri::command]
async fn engine_advance(
    state: State<'_, AppState>,
    request: AdvanceRequest,
) -> Result<Value, TauriError> {
    let svc = Arc::clone(&state.service);
    tauri::async_runtime::spawn_blocking(move || svc.advance(&request))
        .await
        .map_err(|err| Error::failed(format!("advance worker panicked: {err}")))?
        .map_err(Into::into)
}

fn initial_library_roots() -> Vec<LibraryRoot> {
    let mut roots = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--library"
            && let Some(raw) = args.next()
        {
            let (path, label) = match raw.split_once('=') {
                Some((l, p)) => (PathBuf::from(p), Some(l.to_owned())),
                None => (PathBuf::from(raw), None),
            };
            if let Ok(root) = LibraryRoot::open(path, label) {
                roots.push(root);
            }
        }
    }
    if roots.is_empty()
        && let Some(env_paths) = env::var_os("MECHBENCH_LIBRARY")
    {
        for path in env::split_paths(&env_paths) {
            if let Ok(root) = LibraryRoot::open(path, None) {
                roots.push(root);
            }
        }
    }
    roots
}

fn main() {
    let service = Arc::new(WorkbenchService::new(WorkbenchConfig {
        mode: HostMode::Tauri,
        library_roots: initial_library_roots(),
        max_sessions: 24,
    }));

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState { service })
        .invoke_handler(tauri::generate_handler![
            get_capabilities,
            get_catalog,
            list_library,
            list_sessions,
            open_document_bytes,
            open_library_path,
            open_native_files,
            choose_library_dir,
            get_session,
            close_session,
            get_round_timeline,
            engine_act,
            engine_preview,
            engine_advance,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Mechbench desktop application");
}
