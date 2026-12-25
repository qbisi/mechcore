//! Managed `mechcore rpc` child process client with automatic restart when
//! the `mechcore` binary changes on disk.

use std::{
    env,
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Mutex, atomic::AtomicU64, atomic::Ordering},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};

use crate::error::{Result, WorkbenchError};

/// Metadata returned by `mechcore rpc`'s `initialize` handshake.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RpcEngineInfo {
    pub protocol: String,
    pub version: String,
    pub game_build: String,
    pub pack: RpcPackInfo,
    pub parallel: usize,
    pub capabilities: RpcCapabilities,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RpcPackInfo {
    pub id: String,
    pub version: String,
    pub compat_build: String,
    pub fingerprint: String,
    #[serde(default)]
    pub behavior_machines: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RpcCapabilities {
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub has_assets: bool,
}

/// Event filtering level for `mechcore rpc` `timeline` requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineView {
    #[default]
    Playback,
    Full,
}

/// Raw pre-serialized response returned by `mechcore rpc`'s `timeline` method.
#[derive(Clone, Debug)]
pub struct RpcTimelineResponse {
    pub round: i32,
    pub ticks: u32,
    pub seed: Option<i32>,
    pub seed_source: Option<String>,
    pub warnings: Vec<String>,
    /// Pre-serialized `mechcore.timeline` v2 JSON object bytes.
    pub timeline_json: Vec<u8>,
}

/// Transport-neutral interface to the `mechcore rpc` computation backend.
pub trait RpcBackend: Send + Sync {
    /// Returns the active engine info and current worker generation counter
    /// (incremented whenever the underlying `mechcore` binary restarts).
    ///
    /// # Errors
    ///
    /// Returns an error if the RPC process cannot start or initialize.
    fn engine_info(&self) -> Result<(u64, RpcEngineInfo)>;

    /// Exports the static build catalog JSON from `mechcore rpc`.
    ///
    /// # Errors
    ///
    /// Propagates RPC or process errors.
    fn catalog(&self) -> Result<(u64, Value)>;

    /// Exports the merged `ModPack` visual assets JSON (`{ "manifest", "i18n" }`)
    /// from `mechcore rpc`, or `None` when the active pack declares no assets.
    ///
    /// # Errors
    ///
    /// Propagates RPC or process errors.
    fn assets_manifest(&self) -> Result<(u64, Option<Value>)>;

    /// Reads the raw bytes of a declared visual asset file `(pack_id, rel_path)`
    /// via `mechcore rpc`'s `assets` method.
    ///
    /// # Errors
    ///
    /// Propagates RPC refusal, decoding, or process errors.
    fn read_asset_file(&self, pack_id: &str, rel_path: &str) -> Result<Vec<u8>>;

    /// Invokes `mechcore rpc` `convert` on an in-memory YAML/JSON document.
    ///
    /// # Errors
    ///
    /// Propagates RPC usage/refusal or process errors.
    fn convert(&self, input: &str, to: &str, expanded: bool) -> Result<Value>;

    /// Invokes `mechcore rpc` `timeline` for a `layout` or `state` + `actions` context.
    ///
    /// # Errors
    ///
    /// Propagates RPC usage/refusal/cancellation or process errors.
    fn timeline(
        &self,
        context: &Value,
        actions: Option<&Value>,
        seed: Option<i32>,
        view: TimelineView,
    ) -> Result<(u64, RpcTimelineResponse)>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BinaryStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn read_binary_stamp(path: &Path) -> Option<BinaryStamp> {
    let meta = fs::metadata(path).ok()?;
    Some(BinaryStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// Resolves the `mechcore` executable to spawn for `mechcore rpc`.
///
/// Search order:
/// 1. Explicit `--mechcore <path>` flag.
/// 2. `MECHCORE_BIN` environment variable.
/// 3. First `mechcore` (or `mechcore.exe` on Windows) found on `PATH`
///    (resolved to its full path so `mtime` hot-restart tracks rebuilds).
#[must_use]
pub fn resolve_mechcore_bin(explicit: Option<&Path>) -> PathBuf {
    let env_bin = env::var_os("MECHCORE_BIN");
    let path_env = env::var_os("PATH");
    resolve_mechcore_bin_with(explicit, env_bin.as_deref(), path_env.as_deref())
}

fn resolve_mechcore_bin_with(
    explicit: Option<&Path>,
    env_bin: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(raw) = env_bin.filter(|v| !v.is_empty()) {
        return PathBuf::from(raw);
    }

    let bin_name = if cfg!(windows) {
        "mechcore.exe"
    } else {
        "mechcore"
    };
    if let Some(path_env) = path_env {
        for dir in env::split_paths(path_env) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(bin_name)
}

struct LiveChild {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stamp: Option<BinaryStamp>,
    generation: u64,
    info: RpcEngineInfo,
}

impl Drop for LiveChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Persistent `mechcore rpc` subprocess client that automatically restarts the
/// worker whenever the `mechcore` executable is rebuilt on disk.
pub struct MechcoreRpcClient {
    bin_path: PathBuf,
    profile_arg: Option<String>,
    parallel: Option<usize>,
    next_id: AtomicU64,
    next_generation: AtomicU64,
    inner: Mutex<Option<LiveChild>>,
}

impl MechcoreRpcClient {
    /// Creates a new client targeting `bin_path` and optional `--profile` target.
    #[must_use]
    pub fn new(bin_path: PathBuf, profile_arg: Option<String>, parallel: Option<usize>) -> Self {
        Self {
            bin_path,
            profile_arg,
            parallel,
            next_id: AtomicU64::new(1),
            next_generation: AtomicU64::new(1),
            inner: Mutex::new(None),
        }
    }

    fn spawn_child(&self) -> Result<LiveChild> {
        let stamp = read_binary_stamp(&self.bin_path);
        let mut cmd = Command::new(&self.bin_path);
        if let Some(profile) = &self.profile_arg {
            cmd.arg("--profile").arg(profile);
        }
        cmd.arg("rpc");
        if let Some(parallel) = self.parallel {
            cmd.arg("--parallel").arg(parallel.to_string());
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        let mut child = cmd.spawn().map_err(|err| {
            WorkbenchError::failed(format!(
                "failed to spawn `{} rpc`: {err} (pass --mechcore <path> or build `mechcore`)",
                self.bin_path.display()
            ))
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| WorkbenchError::failed("mechcore rpc stdin pipe unavailable"))?;
        let stdout_raw = child
            .stdout
            .take()
            .ok_or_else(|| WorkbenchError::failed("mechcore rpc stdout pipe unavailable"))?;
        let mut stdout = BufReader::new(stdout_raw);

        let init_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let init_raw = send_rpc_raw(
            &mut stdin,
            &mut stdout,
            init_id,
            "initialize",
            Some(json!({ "client": { "name": "mechbench" } })),
        )?;
        let info: RpcEngineInfo = serde_json::from_str(init_raw.get()).map_err(|err| {
            WorkbenchError::failed(format!("invalid mechcore rpc initialize response: {err}"))
        })?;
        for required in ["catalog", "convert", "timeline"] {
            if !info.capabilities.methods.iter().any(|m| m == required) {
                return Err(WorkbenchError::failed(format!(
                    "`{}` does not advertise required `{required}` RPC method; upgrade or rebuild mechcore (with the `timeline` feature enabled)",
                    self.bin_path.display()
                )));
            }
        }
        if info.capabilities.has_assets && !info.capabilities.methods.iter().any(|m| m == "assets")
        {
            return Err(WorkbenchError::failed(format!(
                "`{}` declares pack assets but does not advertise the `assets` RPC method; upgrade mechcore",
                self.bin_path.display()
            )));
        }

        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        Ok(LiveChild {
            child,
            stdin,
            stdout,
            stamp,
            generation,
            info,
        })
    }

    fn ensure_live<'a>(&self, guard: &'a mut Option<LiveChild>) -> Result<&'a mut LiveChild> {
        let needs_restart = match guard.as_mut() {
            None => true,
            Some(live) => {
                let exited = matches!(live.child.try_wait(), Ok(Some(_)) | Err(_));
                let current_stamp = read_binary_stamp(&self.bin_path);
                let binary_changed = current_stamp.is_some() && current_stamp != live.stamp;
                exited || binary_changed
            }
        };
        if needs_restart {
            *guard = None;
            let spawned = self.spawn_child()?;
            *guard = Some(spawned);
        }
        Ok(guard.as_mut().expect("child initialized"))
    }

    fn call_raw(&self, method: &str, params: Option<Value>) -> Result<(u64, Box<RawValue>)> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let live = self.ensure_live(&mut guard)?;
        let generation = live.generation;
        match send_rpc_raw(&mut live.stdin, &mut live.stdout, id, method, params) {
            Ok(raw) => Ok((generation, raw)),
            Err(err) => {
                if err.kind() == crate::error::ErrorKind::Failed {
                    // Drop broken pipe / crashed worker so the next call respawns cleanly.
                    *guard = None;
                }
                Err(err)
            }
        }
    }
}

impl RpcBackend for MechcoreRpcClient {
    fn engine_info(&self) -> Result<(u64, RpcEngineInfo)> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = self.ensure_live(&mut guard)?;
        Ok((live.generation, live.info.clone()))
    }

    fn catalog(&self) -> Result<(u64, Value)> {
        let (generation, raw) = self.call_raw("catalog", None)?;
        let value = serde_json::from_str(raw.get())
            .map_err(|err| WorkbenchError::failed(format!("invalid catalog JSON: {err}")))?;
        Ok((generation, value))
    }

    fn assets_manifest(&self) -> Result<(u64, Option<Value>)> {
        let (generation, info) = self.engine_info()?;
        if !info.capabilities.has_assets {
            return Ok((generation, None));
        }
        let (actual_gen, raw) = self.call_raw("assets", None)?;
        let envelope: RawAssetsManifestEnvelope = serde_json::from_str(raw.get())
            .map_err(|err| WorkbenchError::failed(format!("invalid assets RPC response: {err}")))?;
        Ok((actual_gen, envelope.assets))
    }

    fn read_asset_file(&self, pack_id: &str, rel_path: &str) -> Result<Vec<u8>> {
        let (_, raw) = self.call_raw(
            "assets",
            Some(json!({
                "pack_id": pack_id,
                "path": rel_path,
            })),
        )?;
        let envelope: RawAssetFileEnvelope = serde_json::from_str(raw.get()).map_err(|err| {
            WorkbenchError::failed(format!("invalid asset file RPC response: {err}"))
        })?;
        if envelope.encoding != "base64" {
            return Err(WorkbenchError::failed(format!(
                "unsupported asset file encoding {:?}",
                envelope.encoding
            )));
        }
        decode_base64_standard(&envelope.data)
    }

    fn convert(&self, input: &str, to: &str, expanded: bool) -> Result<Value> {
        let (_, raw) = self.call_raw(
            "convert",
            Some(json!({
                "input": input,
                "to": to,
                "expanded": expanded,
            })),
        )?;
        serde_json::from_str(raw.get())
            .map_err(|err| WorkbenchError::failed(format!("invalid convert JSON: {err}")))
    }

    fn timeline(
        &self,
        context: &Value,
        actions: Option<&Value>,
        seed: Option<i32>,
        view: TimelineView,
    ) -> Result<(u64, RpcTimelineResponse)> {
        let mut params = serde_json::Map::new();
        params.insert("context".to_owned(), context.clone());
        if let Some(actions) = actions {
            params.insert("actions".to_owned(), actions.clone());
        }
        if let Some(seed) = seed {
            params.insert("seed".to_owned(), json!(seed));
        }
        params.insert("view".to_owned(), json!(view));

        let (generation, raw) = self.call_raw("timeline", Some(Value::Object(params)))?;
        let parsed = parse_timeline_response(raw.get())?;
        Ok((generation, parsed))
    }
}

#[derive(Deserialize)]
struct RawAssetsManifestEnvelope {
    assets: Option<Value>,
}

#[derive(Deserialize)]
struct RawAssetFileEnvelope {
    encoding: String,
    data: String,
}

fn decode_base64_standard(input: &str) -> Result<Vec<u8>> {
    let (chunks, remainder) = input.as_bytes().as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(WorkbenchError::failed(
            "invalid base64 payload length from mechcore rpc",
        ));
    }
    let mut out = Vec::with_capacity(chunks.len() * 3);
    for (idx, &[c0, c1, c2, c3]) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        let v0 = decode_b64_digit(c0)?;
        let v1 = decode_b64_digit(c1)?;
        out.push((v0 << 2) | (v1 >> 4));
        if c2 == b'=' {
            if !is_last || c3 != b'=' {
                return Err(WorkbenchError::failed(
                    "invalid base64 padding from mechcore rpc",
                ));
            }
            break;
        }
        let v2 = decode_b64_digit(c2)?;
        out.push((v1 << 4) | (v2 >> 2));
        if c3 == b'=' {
            if !is_last {
                return Err(WorkbenchError::failed(
                    "invalid base64 padding from mechcore rpc",
                ));
            }
            break;
        }
        let v3 = decode_b64_digit(c3)?;
        out.push((v2 << 6) | v3);
    }
    Ok(out)
}

fn decode_b64_digit(byte: u8) -> Result<u8> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(WorkbenchError::failed(format!(
            "invalid base64 byte 0x{byte:02x} from mechcore rpc"
        ))),
    }
}

#[derive(Deserialize)]
struct RawRpcEnvelope {
    id: Option<Value>,
    result: Option<Box<RawValue>>,
    error: Option<RpcErrorPayload>,
}

#[derive(Deserialize)]
struct RpcErrorPayload {
    code: i32,
    message: String,
    #[serde(default)]
    data: Option<RpcErrorData>,
}

#[derive(Deserialize)]
struct RpcErrorData {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    sites: Vec<String>,
    #[serde(default)]
    details: Option<Value>,
}

#[derive(Deserialize)]
struct RawTimelineEnvelope {
    round: i32,
    #[serde(default)]
    seed: Option<i32>,
    #[serde(default)]
    seed_source: Option<String>,
    #[serde(default)]
    warnings: Vec<String>,
    timeline: Box<RawValue>,
}

#[derive(Deserialize)]
struct TimelineTicksPeek {
    ticks: u32,
}

/// Parses a `timeline` RPC result object while keeping the inner `timeline` JSON
/// serialized as raw UTF-8 bytes (zero intermediate `Value` DOM allocation).
pub fn parse_timeline_response(raw_json: &str) -> Result<RpcTimelineResponse> {
    let envelope: RawTimelineEnvelope = serde_json::from_str(raw_json).map_err(|err| {
        WorkbenchError::failed(format!("invalid timeline RPC result envelope: {err}"))
    })?;
    let peek: TimelineTicksPeek = serde_json::from_str(envelope.timeline.get())
        .map_err(|err| WorkbenchError::failed(format!("timeline missing ticks field: {err}")))?;
    Ok(RpcTimelineResponse {
        round: envelope.round,
        ticks: peek.ticks,
        seed: envelope.seed,
        seed_source: envelope.seed_source,
        warnings: envelope.warnings,
        timeline_json: envelope.timeline.get().as_bytes().to_vec(),
    })
}

fn send_rpc_raw(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    id: u64,
    method: &str,
    params: Option<Value>,
) -> Result<Box<RawValue>> {
    let mut req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
    });
    if let Some(params) = params {
        req["params"] = params;
    }
    let mut line = serde_json::to_vec(&req)
        .map_err(|err| WorkbenchError::failed(format!("failed to encode RPC request: {err}")))?;
    line.push(b'\n');
    stdin
        .write_all(&line)
        .and_then(|()| stdin.flush())
        .map_err(|err| WorkbenchError::failed(format!("mechcore rpc write failed: {err}")))?;

    let mut response_line = String::new();
    loop {
        response_line.clear();
        let read = stdout
            .read_line(&mut response_line)
            .map_err(|err| WorkbenchError::failed(format!("mechcore rpc read failed: {err}")))?;
        if read == 0 {
            return Err(WorkbenchError::failed(
                "mechcore rpc exited unexpectedly before responding",
            ));
        }
        let trimmed = response_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let envelope: RawRpcEnvelope = serde_json::from_str(trimmed).map_err(|err| {
            WorkbenchError::failed(format!("invalid JSON-RPC response from mechcore: {err}"))
        })?;
        if envelope.id.as_ref().and_then(Value::as_u64) != Some(id) {
            return Err(WorkbenchError::failed(format!(
                "unexpected JSON-RPC response id {:?} (expected {id})",
                envelope.id
            )));
        }
        if let Some(err) = envelope.error {
            return Err(map_rpc_error(err));
        }
        return envelope
            .result
            .ok_or_else(|| WorkbenchError::failed("JSON-RPC response missing result and error"));
    }
}

fn map_rpc_error(err: RpcErrorPayload) -> WorkbenchError {
    let reason = err
        .data
        .as_ref()
        .and_then(|d| d.reason.clone())
        .unwrap_or(err.message);
    let sites = err
        .data
        .as_ref()
        .map(|d| d.sites.clone())
        .unwrap_or_default();
    let details = err.data.as_ref().and_then(|d| d.details.clone());
    let base = match (err.code, err.data.as_ref().and_then(|d| d.kind.as_deref())) {
        (-32800, _) => WorkbenchError::cancelled(reason),
        (-32700 | -32600 | -32601 | -32602, _) | (_, Some("usage")) => {
            WorkbenchError::usage(reason)
        }
        (-32001, _) | (_, Some("refused")) => WorkbenchError::refused(reason),
        _ => WorkbenchError::failed(reason),
    };
    base.with_sites(sites).with_details(details)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_standard_rfc4648_base64_vectors() {
        assert_eq!(decode_base64_standard("").unwrap(), b"");
        assert_eq!(decode_base64_standard("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64_standard("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64_standard("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64_standard("Zm9vYmFy").unwrap(), b"foobar");
        assert!(decode_base64_standard("abc").is_err());
        assert!(decode_base64_standard("Zg=a").is_err());
        assert!(decode_base64_standard("Zg==Zm9v").is_err());
    }

    #[test]
    fn resolves_mechcore_bin_by_flag_env_then_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin_name = if cfg!(windows) {
            "mechcore.exe"
        } else {
            "mechcore"
        };
        let on_path = dir.path().join(bin_name);
        fs::write(&on_path, b"bin").unwrap();
        let path_env = env::join_paths([dir.path()]).unwrap();

        assert_eq!(
            resolve_mechcore_bin_with(
                Some(Path::new("/explicit/mechcore")),
                Some(OsStr::new("/env/mechcore")),
                Some(&path_env),
            ),
            PathBuf::from("/explicit/mechcore")
        );
        assert_eq!(
            resolve_mechcore_bin_with(None, Some(OsStr::new("/env/mechcore")), Some(&path_env)),
            PathBuf::from("/env/mechcore")
        );
        assert_eq!(
            resolve_mechcore_bin_with(None, Some(OsStr::new("")), Some(&path_env)),
            on_path
        );
        assert_eq!(
            resolve_mechcore_bin_with(None, None, Some(OsStr::new(""))),
            PathBuf::from(bin_name)
        );
    }
}
