//! Stateless JSON-RPC 2.0 server (`mechcore rpc`) and shared bidirectional RPC stack.

pub(crate) mod engine;
pub(crate) mod session;
pub(crate) mod wire;

use std::{num::NonZeroUsize, sync::Arc};

use mechcore_engine::MechEngine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::cli::{Args, Failure, Outcome, ProfileSpec, Verdict};
use engine::{ComputeJob, ComputePool, RefStore};
use wire::{
    IncomingMessage, ParsedFrame, RequestId, RpcError, ok_response, ok_response_ref, parse_line,
};

pub(crate) const fn supported_methods() -> &'static [&'static str] {
    #[cfg(feature = "timeline")]
    {
        &["rules", "assets", "convert", "act", "simulate", "timeline"]
    }
    #[cfg(not(feature = "timeline"))]
    {
        &["rules", "assets", "convert", "act", "simulate"]
    }
}

/// Minimal pack identity shared by standalone RPC `initialize` results and
/// `arena`/`solve` reverse `initialize` handshake params.
#[derive(Serialize)]
pub(crate) struct RpcPackIdentity {
    id: String,
    version: String,
    schema_version: u32,
    fingerprint: String,
}

pub(crate) fn rpc_pack_identity(engine: &MechEngine) -> RpcPackIdentity {
    let info = engine.pack_info();
    RpcPackIdentity {
        id: info.id,
        version: info.version,
        schema_version: info.schema_version,
        fingerprint: info.fingerprint,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelParams {
    pub(crate) id: RequestId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitializeParams {
    #[serde(rename = "client")]
    _client: Option<serde::de::IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RulesParams {
    #[serde(default)]
    build: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssetsParams {
    #[serde(default)]
    pack_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

/// Validates and serves a stateless `assets` request without claiming a worker slot.
///
/// - Omitted / `{}` params return `{"assets": { "manifest", "i18n" } | null}`.
/// - `{"pack_id": "<id>", "path": "<rel_path>"}` returns the declared asset
///   file encoded as standard RFC 4648 base64 (`{"pack_id", "path", "encoding", "data"}`).
fn handle_assets_request(id: &RequestId, params: Option<Value>, pool: &ComputePool) -> Value {
    if pool.contains_id(id) {
        return RpcError::invalid_params(
            "assets",
            Failure::usage("duplicate in-flight request id"),
        )
        .to_response(Some(id));
    }
    let params = match params {
        None => AssetsParams::default(),
        Some(params_val) => match serde_json::from_value::<AssetsParams>(params_val) {
            Ok(parsed) => parsed,
            Err(e) => {
                return RpcError::invalid_params("assets", Failure::usage(e.to_string()))
                    .to_response(Some(id));
            }
        },
    };
    match (params.pack_id, params.path) {
        (None, None) => match pool.engine().export_assets_json() {
            Ok(assets) => ok_response(id, json!({ "assets": assets })),
            Err(error) => {
                RpcError::from_failure("assets", Failure::from(error)).to_response(Some(id))
            }
        },
        (Some(pack_id), Some(path)) => match pool.engine().read_asset_bytes(&pack_id, &path) {
            Ok(bytes) => ok_response(
                id,
                json!({
                    "pack_id": pack_id,
                    "path": path,
                    "encoding": "base64",
                    "data": encode_base64_standard(&bytes),
                }),
            ),
            Err(error) => {
                RpcError::from_failure("assets", Failure::from(error)).to_response(Some(id))
            }
        },
        _ => RpcError::invalid_params(
            "assets",
            Failure::usage("pack_id and path must be provided together"),
        )
        .to_response(Some(id)),
    }
}

fn encode_base64_standard(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, remainder) = input.as_chunks::<3>();
    for &[b0, b1, b2] in chunks {
        let b0 = usize::from(b0);
        let b1 = usize::from(b1);
        let b2 = usize::from(b2);
        out.push(char::from(ALPHABET[b0 >> 2]));
        out.push(char::from(ALPHABET[((b0 & 0x03) << 4) | (b1 >> 4)]));
        out.push(char::from(ALPHABET[((b1 & 0x0f) << 2) | (b2 >> 6)]));
        out.push(char::from(ALPHABET[b2 & 0x3f]));
    }
    match remainder {
        [] => {}
        [b0] => {
            let b0 = usize::from(*b0);
            out.push(char::from(ALPHABET[b0 >> 2]));
            out.push(char::from(ALPHABET[(b0 & 0x03) << 4]));
            out.push('=');
            out.push('=');
        }
        [b0, b1] => {
            let b0 = usize::from(*b0);
            let b1 = usize::from(*b1);
            out.push(char::from(ALPHABET[b0 >> 2]));
            out.push(char::from(ALPHABET[((b0 & 0x03) << 4) | (b1 >> 4)]));
            out.push(char::from(ALPHABET[(b1 & 0x0f) << 2]));
            out.push('=');
        }
        _ => unreachable!(),
    }
    out
}

/// Validates and serves a stateless `rules` request without claiming a worker slot.
pub(crate) fn handle_rules_request(
    id: &RequestId,
    params: Option<Value>,
    pool: &ComputePool,
) -> Value {
    if pool.contains_id(id) {
        return RpcError::invalid_params("rules", Failure::usage("duplicate in-flight request id"))
            .to_response(Some(id));
    }
    let params = match params {
        Some(params_val) => match serde_json::from_value::<RulesParams>(params_val) {
            Ok(parsed) => parsed,
            Err(e) => {
                return RpcError::invalid_params("rules", Failure::usage(e.to_string()))
                    .to_response(Some(id));
            }
        },
        None => RulesParams::default(),
    };
    match pool.engine().export_catalog_json(params.build.as_deref()) {
        Ok(rules) => ok_response(id, rules),
        Err(error) => RpcError::from_failure("rules", Failure::from(error)).to_response(Some(id)),
    }
}

/// Runs `mechcore rpc [--parallel <N>]`.
pub(crate) fn run(mut args: Args, profile: &ProfileSpec) -> Outcome {
    let parallel = args
        .parsed::<NonZeroUsize>("--parallel", "a positive number of worker threads")?
        .unwrap_or_else(|| std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
        .get();
    args.finish()?;
    let engine = profile.load_required("rpc")?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::failed(e.to_string()))?;

    runtime
        .block_on(serve(parallel, engine))
        .map(|()| Verdict::Yes)
}

async fn write_response<T: serde::Serialize + ?Sized>(
    stdout: &mut tokio::io::Stdout,
    value: &T,
) -> Result<(), Failure> {
    let mut line = serde_json::to_vec(value).map_err(|e| Failure::failed(e.to_string()))?;
    line.push(b'\n');
    stdout
        .write_all(&line)
        .await
        .map_err(|e| Failure::failed(e.to_string()))?;
    stdout
        .flush()
        .await
        .map_err(|e| Failure::failed(e.to_string()))?;
    Ok(())
}

async fn serve(parallel: usize, engine: Arc<MechEngine>) -> Result<(), Failure> {
    let mut lines = BufReader::new(tokio::io::stdin()).split(b'\n');
    let mut stdout = tokio::io::stdout();
    let empty_refs = Arc::new(RefStore::new());
    let mut pool = ComputePool::new(parallel, engine);
    let mut eof = false;

    loop {
        if eof && pool.is_idle() {
            break;
        }
        tokio::select! {
            completed = pool.next_completed(), if !pool.is_running_empty() => {
                let Some(joined) = completed else { continue };
                let (id, result) = joined.map_err(|e| Failure::failed(e.to_string()))?;
                match result {
                    Ok(output) => {
                        write_response(&mut stdout, &ok_response_ref(&id, &output)).await?;
                    }
                    Err(err) => {
                        write_response(&mut stdout, &err.to_response(Some(&id))).await?;
                    }
                }
            }
            segment = lines.next_segment(), if !eof => {
                match segment.map_err(|e| Failure::failed(e.to_string()))? {
                    None => eof = true,
                    Some(raw) => {
                        let ParsedFrame::Items(items) = parse_line(&raw) else {
                            continue;
                        };
                        for item in items {
                            handle_item(item, parallel, &empty_refs, &mut pool, &mut stdout).await?;
                        }
                    }
                }
            }
        }
    }
    stdout
        .flush()
        .await
        .map_err(|e| Failure::failed(e.to_string()))?;
    Ok(())
}

async fn handle_item(
    item: IncomingMessage,
    parallel: usize,
    empty_refs: &Arc<RefStore>,
    pool: &mut ComputePool,
    stdout: &mut tokio::io::Stdout,
) -> Result<(), Failure> {
    match item {
        IncomingMessage::Invalid { id, error } => {
            write_response(stdout, &error.to_response(id.as_ref())).await?;
        }
        IncomingMessage::Response { id, .. } => {
            let resp =
                RpcError::invalid_request("rpc", "unexpected JSON-RPC response on rpc stdin")
                    .to_response(Some(&id));
            write_response(stdout, &resp).await?;
        }
        IncomingMessage::Notification { method, params } => {
            if method == "$/cancel"
                && let Some(params_val) = params
                && let Ok(CancelParams { id }) = serde_json::from_value(params_val)
                && let Some((cid, err)) = pool.cancel(&id)
            {
                write_response(stdout, &err.to_response(Some(&cid))).await?;
            }
        }
        IncomingMessage::Request { id, method, params } => {
            if method == "initialize" {
                if pool.contains_id(&id) {
                    let resp = RpcError::invalid_params(
                        "initialize",
                        Failure::usage("duplicate in-flight request id"),
                    )
                    .to_response(Some(&id));
                    write_response(stdout, &resp).await?;
                    return Ok(());
                }
                if let Some(params_val) = params
                    && let Err(e) = serde_json::from_value::<InitializeParams>(params_val)
                {
                    let resp =
                        RpcError::invalid_params("initialize", Failure::usage(e.to_string()))
                            .to_response(Some(&id));
                    write_response(stdout, &resp).await?;
                    return Ok(());
                }
                let engine = pool.engine();
                let result = json!({
                    "protocol": "mechcore-rpc",
                    "version": mechcore_document::version(),
                    "game_build": engine.game_build(),
                    "pack": rpc_pack_identity(engine),
                    "parallel": parallel,
                    "capabilities": {
                        "methods": supported_methods(),
                        "has_assets": engine.has_assets(),
                    }
                });
                write_response(stdout, &ok_response(&id, result)).await?;
                return Ok(());
            }
            if method == "rules" {
                let resp = handle_rules_request(&id, params, pool);
                write_response(stdout, &resp).await?;
                return Ok(());
            }
            if method == "assets" {
                let resp = handle_assets_request(&id, params, pool);
                write_response(stdout, &resp).await?;
                return Ok(());
            }
            let job = match method.as_str() {
                "convert" => ComputeJob::Convert { params },
                "act" => ComputeJob::Act {
                    params,
                    refs: Arc::clone(empty_refs),
                },
                "simulate" => ComputeJob::Simulate {
                    params,
                    refs: Arc::clone(empty_refs),
                },
                #[cfg(feature = "timeline")]
                "timeline" => ComputeJob::Timeline {
                    params,
                    refs: Arc::clone(empty_refs),
                },
                _ => {
                    let resp = RpcError::method_not_found("rpc", &method).to_response(Some(&id));
                    write_response(stdout, &resp).await?;
                    return Ok(());
                }
            };
            if let Some(err) = pool.enqueue(id.clone(), job) {
                write_response(stdout, &err.to_response(Some(&id))).await?;
            }
        }
    }
    Ok(())
}
