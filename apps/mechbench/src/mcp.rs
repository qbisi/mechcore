//! Antigravity MCP App (`aux_pane`) stdio server (`mechbench mcp`).
//!
//! Hosts the regular Axum HTTP workbench on an ephemeral loopback port and
//! exposes a single `show_battle` tool backed by `ui://mechbench/host.html`,
//! allowing Antigravity to manage the process lifecycle with zero background
//! daemon tasks and hot-switch battles inside the side pane via `postMessage`.

use std::{path::Path, sync::Arc};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::service::WorkbenchService;

pub const UI_RESOURCE_URI: &str = "ui://mechbench/host.html";
pub const UI_MIME_TYPE: &str = "text/html;profile=mcp-app";
const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

#[derive(Default, Deserialize)]
struct ShowBattleArgs {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    seed: Option<i32>,
    #[serde(default)]
    round: Option<usize>,
    #[serde(default)]
    autoplay: Option<bool>,
}

/// Runs the stdio MCP JSON-RPC loop bound to an already-listening local HTTP `origin`.
///
/// # Errors
///
/// Returns an I/O error if reading stdin or writing stdout fails.
pub async fn serve_stdio(service: Arc<WorkbenchService>, origin: String) -> std::io::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();

    while let Some(raw_line) = lines.next_line().await? {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
            let err = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": "Parse error" }
            });
            write_line(&mut stdout, &err).await?;
            continue;
        };
        if let Some(reply) = handle_message(&parsed, &service, &origin).await {
            write_line(&mut stdout, &reply).await?;
        }
    }
    stdout.flush().await?;
    Ok(())
}

async fn write_line(stdout: &mut tokio::io::Stdout, value: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_default();
    bytes.push(b'\n');
    stdout.write_all(&bytes).await?;
    stdout.flush().await
}

fn negotiate_protocol(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|req| {
            SUPPORTED_PROTOCOL_VERSIONS
                .iter()
                .copied()
                .find(|&ver| ver == req)
        })
        .unwrap_or(DEFAULT_PROTOCOL_VERSION)
}

fn tools_schema() -> Value {
    json!([
        {
            "name": "show_battle",
            "description": "Open or focus a Mechabellum battle (layout, fight, or match YAML) in the Mechbench side pane. Call with empty arguments `{}` to open the interactive workbench.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to a local layout, fight, or match YAML file."
                    },
                    "content": {
                        "type": "string",
                        "description": "Inline YAML content of a layout, fight, or match document."
                    },
                    "name": {
                        "type": "string",
                        "description": "Display filename when providing inline content (default: battle.yaml)."
                    },
                    "seed": {
                        "type": "integer",
                        "description": "Optional simulation seed override for layout documents."
                    },
                    "round": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional 0-based round index to focus immediately."
                    },
                    "autoplay": {
                        "type": "boolean",
                        "description": "Override whether playback starts automatically."
                    }
                }
            },
            "_meta": {
                "ui": {
                    "resourceUri": UI_RESOURCE_URI
                },
                "com.google.antigravity/ui": {
                    "entrypoints": [
                        {
                            "type": "aux_pane",
                            "title": "Mechbench",
                            "hideFloatingComposer": true
                        }
                    ]
                }
            }
        }
    ])
}

fn resources_schema() -> Value {
    json!([
        {
            "uri": UI_RESOURCE_URI,
            "name": "mechbench_host",
            "description": "Full-bleed Mechbench battle inspector host for Antigravity side pane.",
            "mimeType": UI_MIME_TYPE
        }
    ])
}

const HOST_HTML_TEMPLATE: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <meta name="color-scheme" content="dark">
  <title>Mechbench</title>
  <style>
    html, body {
      margin: 0;
      padding: 0;
      width: 100%;
      height: 100%;
      overflow: hidden;
      background: #0b1120;
    }
    iframe {
      display: block;
      width: 100%;
      height: 100%;
      border: 0;
      background: #0b1120;
    }
  </style>
</head>
<body>
  <iframe id="bench-frame" title="Mechbench" allow="fullscreen"></iframe>
  <script>
    (() => {
      const PROTOCOL_VERSION = '2026-01-26';
      const DEFAULT_ORIGIN = __MECHBENCH_ORIGIN__;
      const frame = document.getElementById('bench-frame');
      let rpcId = 1;
      let loadedOrigin = '';
      let frameReady = false;
      let pendingFocus = null;
      const pendingRequests = new Map();

      function buildUrl(origin, payload) {
        const url = new URL('/', origin);
        if (payload?.sessionId) {
          url.searchParams.set('session', String(payload.sessionId));
          if (payload.round != null) url.searchParams.set('round', String(payload.round));
          if (payload.autoplay != null) url.searchParams.set('autoplay', payload.autoplay ? '1' : '0');
        }
        return url.toString();
      }

      function flushFocus() {
        if (!frameReady || !pendingFocus || !loadedOrigin) return;
        frame.contentWindow?.postMessage({ type: 'mechbench:focus', ...pendingFocus }, loadedOrigin);
        pendingFocus = null;
      }

      frame.addEventListener('load', () => {
        frameReady = true;
        flushFocus();
      });

      function applyPayload(payload) {
        const origin = typeof payload?.origin === 'string' && payload.origin ? payload.origin : DEFAULT_ORIGIN;
        if (!origin) return;
        if (loadedOrigin !== origin) {
          loadedOrigin = origin;
          frameReady = false;
          pendingFocus = null;
          frame.src = buildUrl(origin, payload);
          return;
        }
        if (payload?.sessionId) {
          pendingFocus = {
            sessionId: String(payload.sessionId),
            round: payload.round ?? undefined,
            autoplay: payload.autoplay ?? undefined,
          };
          flushFocus();
        }
      }

      function sendRequest(method, params) {
        const id = rpcId++;
        return new Promise((resolve, reject) => {
          const timer = setTimeout(() => {
            pendingRequests.delete(id);
            reject(new Error(method + ' timed out'));
          }, 15000);
          pendingRequests.set(id, { resolve, reject, timer });
          window.parent.postMessage({ jsonrpc: '2.0', id, method, params }, '*');
        });
      }

      window.addEventListener('message', (event) => {
        if (event.source !== window.parent) return;
        const msg = event.data;
        if (!msg || typeof msg !== 'object' || msg.jsonrpc !== '2.0') return;
        if (msg.id !== undefined && !msg.method) {
          const pending = pendingRequests.get(msg.id);
          if (!pending) return;
          clearTimeout(pending.timer);
          pendingRequests.delete(msg.id);
          if (msg.error) pending.reject(new Error(msg.error.message || 'Host error'));
          else pending.resolve(msg.result);
          return;
        }
        if (msg.method === 'ui/notifications/tool-result') {
          applyPayload(msg.params?.structuredContent ?? msg.params);
        } else if (msg.method === 'ui/resource-teardown' && msg.id !== undefined) {
          window.parent.postMessage({ jsonrpc: '2.0', id: msg.id, result: {} }, '*');
        }
      });

      (async () => {
        try {
          await sendRequest('ui/initialize', {
            protocolVersion: PROTOCOL_VERSION,
            appInfo: { name: 'Mechbench', version: '0.1.0' },
            appCapabilities: { availableDisplayModes: ['inline', 'fullscreen'] },
          });
          window.parent.postMessage({ jsonrpc: '2.0', method: 'ui/notifications/initialized', params: {} }, '*');
        } catch {
          // Fall back to loading the local workbench directly.
        }
        if (!loadedOrigin) applyPayload({ origin: DEFAULT_ORIGIN });
      })();
    })();
  </script>
</body>
</html>"#;

fn host_html(origin: &str) -> String {
    let origin_json = serde_json::to_string(origin).unwrap_or_else(|_| "\"\"".to_owned());
    HOST_HTML_TEMPLATE.replace("__MECHBENCH_ORIGIN__", &origin_json)
}

fn handle_resource_read(id: &Value, params: Option<&Value>, origin: &str) -> Value {
    let uri = params
        .and_then(|p| p.get("uri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if uri != UI_RESOURCE_URI {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32002, "message": format!("Resource not found: {uri}") }
        });
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "contents": [
                {
                    "uri": UI_RESOURCE_URI,
                    "mimeType": UI_MIME_TYPE,
                    "text": host_html(origin),
                    "_meta": {
                        "ui": {
                            "prefersBorder": false,
                            "csp": {
                                "frameDomains": [origin]
                            }
                        }
                    }
                }
            ]
        }
    })
}

async fn handle_tool_call(
    id: &Value,
    params: Option<&Value>,
    service: &Arc<WorkbenchService>,
    origin: &str,
) -> Value {
    let name = params
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if name != "show_battle" {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "isError": true,
                "content": [{ "type": "text", "text": format!("Unknown tool: {name}") }]
            }
        });
    }
    let raw_args = params
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let args: ShowBattleArgs = match serde_json::from_value(raw_args) {
        Ok(parsed) => parsed,
        Err(err) => {
            return json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "isError": true,
                    "content": [{ "type": "text", "text": format!("Invalid arguments: {err}") }]
                }
            });
        }
    };
    let result = handle_show_battle(Arc::clone(service), origin, args).await;
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

async fn handle_message(
    msg: &Value,
    service: &Arc<WorkbenchService>,
    origin: &str,
) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str)?;
    let id = msg.get("id").cloned();
    let params = msg.get("params");

    match method {
        "initialize" => {
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str);
            let id = id?;
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": negotiate_protocol(requested),
                    "capabilities": { "tools": {}, "resources": {} },
                    "serverInfo": {
                        "name": "mechbench",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }))
        }
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => id.map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        "tools/list" => id.map(|id| {
            json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools_schema() } })
        }),
        "resources/list" => id.map(|id| {
            json!({ "jsonrpc": "2.0", "id": id, "result": { "resources": resources_schema() } })
        }),
        "resources/templates/list" => id.map(|id| {
            json!({ "jsonrpc": "2.0", "id": id, "result": { "resourceTemplates": [] } })
        }),
        "prompts/list" => id.map(|id| {
            json!({ "jsonrpc": "2.0", "id": id, "result": { "prompts": [] } })
        }),
        "resources/read" => Some(handle_resource_read(id.as_ref()?, params, origin)),
        "tools/call" => Some(handle_tool_call(id.as_ref()?, params, service, origin).await),
        other => id.map(|id| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {other}") }
            })
        }),
    }
}

async fn handle_show_battle(
    service: Arc<WorkbenchService>,
    origin: &str,
    args: ShowBattleArgs,
) -> Value {
    if args.path.is_some() && args.content.is_some() {
        return json!({
            "isError": true,
            "content": [{ "type": "text", "text": "Provide either `path` or `content`, not both." }]
        });
    }
    if args.path.is_none() && args.content.is_none() {
        return json!({
            "content": [{ "type": "text", "text": format!("Mechbench ready at {origin}.") }],
            "structuredContent": { "origin": origin }
        });
    }

    let seed = args.seed;
    let opened = tokio::task::spawn_blocking(move || {
        if let Some(path) = args.path {
            service.open_file_path(Path::new(&path), seed)
        } else {
            let content = args.content.unwrap_or_default();
            let name = args
                .name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "battle.yaml".to_owned());
            service.open_bytes(&name, content.as_bytes(), seed)
        }
    })
    .await;

    let summary = match opened {
        Ok(Ok(summary)) => summary,
        Ok(Err(err)) => {
            return json!({
                "isError": true,
                "content": [{ "type": "text", "text": err.to_string() }]
            });
        }
        Err(err) => {
            return json!({
                "isError": true,
                "content": [{ "type": "text", "text": format!("battle loader panicked: {err}") }]
            });
        }
    };

    let round_count = summary.rounds.len();
    let mut structured = json!({
        "origin": origin,
        "sessionId": summary.id,
        "title": summary.title,
        "kind": summary.kind,
        "rounds": round_count,
    });
    if let Some(round) = args.round {
        structured["round"] = json!(round);
    }
    if let Some(autoplay) = args.autoplay {
        structured["autoplay"] = json!(autoplay);
    }

    json!({
        "content": [{
            "type": "text",
            "text": format!(
                "Opened {} ({}, {} round(s), session {}) in Mechbench.",
                summary.title, summary.kind, round_count, summary.id
            )
        }],
        "structuredContent": structured
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::tests::MockRpcBackend, service::WorkbenchConfig};

    fn test_service() -> Arc<WorkbenchService> {
        Arc::new(WorkbenchService::new(WorkbenchConfig {
            rpc: Arc::new(MockRpcBackend::new()),
            assets: None,
            library_roots: Vec::new(),
            max_sessions: 4,
        }))
    }

    #[tokio::test]
    async fn mcp_handshake_resource_csp_and_show_battle() {
        let svc = test_service();
        let origin = "http://127.0.0.1:43210";

        let init = handle_message(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}),
            &svc,
            origin,
        )
        .await
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");

        let tools = handle_message(
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            &svc,
            origin,
        )
        .await
        .unwrap();
        let tool = &tools["result"]["tools"][0];
        assert_eq!(tool["name"], "show_battle");
        assert_eq!(tool["_meta"]["ui"]["resourceUri"], UI_RESOURCE_URI);
        assert_eq!(
            tool["_meta"]["com.google.antigravity/ui"]["entrypoints"][0]["type"],
            "aux_pane"
        );

        let res = handle_message(
            &json!({"jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": {"uri": UI_RESOURCE_URI}}),
            &svc,
            origin,
        )
        .await
        .unwrap();
        let content = &res["result"]["contents"][0];
        assert_eq!(content["mimeType"], UI_MIME_TYPE);
        assert_eq!(content["_meta"]["ui"]["csp"]["frameDomains"][0], origin);
        assert!(content["text"].as_str().unwrap().contains(origin));

        // Empty args `{}` opens the default workbench without error.
        let empty_call = handle_message(
            &json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "show_battle", "arguments": {}}}),
            &svc,
            origin,
        )
        .await
        .unwrap();
        assert_eq!(empty_call["result"]["structuredContent"]["origin"], origin);
        assert!(empty_call["result"].get("isError").is_none());

        // Inline YAML opens a session and returns its sessionId + launch hints.
        let show = handle_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "show_battle",
                    "arguments": {
                        "content": "kind: layout\nround: 1\n",
                        "name": "probe.yaml",
                        "round": 0,
                        "autoplay": true
                    }
                }
            }),
            &svc,
            origin,
        )
        .await
        .unwrap();
        assert_eq!(show["result"]["structuredContent"]["title"], "probe");
        assert_eq!(show["result"]["structuredContent"]["sessionId"], "s1");
        assert_eq!(show["result"]["structuredContent"]["autoplay"], true);
    }
}
