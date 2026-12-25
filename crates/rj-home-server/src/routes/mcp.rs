use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use rj_home_core::playback::store::DEFAULT_SCOPE;
use rj_home_core::playback::PlaylistPlayMode;
use rj_home_core::AppError;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: Option<String>,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// `POST /mcp` — Streamable HTTP MCP endpoint with Origin / DNS-rebinding guard.
pub async fn mcp_endpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<JsonRpcRequest>,
) -> Result<impl IntoResponse, ApiError> {
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !is_allowed_local_origin(origin) {
            return Err(AppError::forbidden("disallowed MCP Origin header").into());
        }
    }

    let id = req.id.clone().unwrap_or(Value::Null);
    let result = match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": "2025-03-26",
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "rj-home-skill",
                "version": state.build_info.version
            }
        })),
        "tools/list" => Ok(json!({ "tools": mcp_tool_definitions() })),
        "tools/call" => handle_tool_call(&state, &req.params).await,
        other => Err(format!("method not found: {other}")),
    };

    let body = match result {
        Ok(val) => json!({ "jsonrpc": "2.0", "id": id, "result": val }),
        Err(msg) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": msg }
        }),
    };
    Ok((StatusCode::OK, Json(body)))
}

async fn handle_tool_call(state: &AppState, params: &Value) -> Result<Value, String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing tool name".to_string())?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let scope = args
        .get("scope")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SCOPE);

    let payload = match name {
        "rj_home_status" => {
            let snap = state.store.snapshot(scope, 10).map_err(|e| e.to_string())?;
            serde_json::to_value(snap).map_err(|e| e.to_string())?
        }
        "rj_home_search" => {
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "query is required".to_string())?;
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(5) as usize;
            let outcome = state
                .youtube
                .search(q, limit)
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(outcome).map_err(|e| e.to_string())?
        }
        "rj_home_play" => {
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "query is required".to_string())?;
            let replace = args
                .get("replace_queue")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let outcome = state
                .youtube
                .search(q, 5)
                .await
                .map_err(|e| e.to_string())?;
            let first = outcome
                .tracks
                .first()
                .ok_or_else(|| format!("no results for '{q}'"))?;
            if replace {
                state.store.clear_queue(scope).map_err(|e| e.to_string())?;
            }
            let item = state
                .store
                .enqueue_front(scope, first, Some("mcp"))
                .map_err(|e| e.to_string())?;
            serde_json::to_value(item).map_err(|e| e.to_string())?
        }
        "rj_home_queue_add" => {
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "query is required".to_string())?;
            let outcome = state
                .youtube
                .search(q, 5)
                .await
                .map_err(|e| e.to_string())?;
            let first = outcome
                .tracks
                .first()
                .ok_or_else(|| format!("no results for '{q}'"))?;
            let items = state
                .store
                .enqueue(scope, std::slice::from_ref(first), Some("mcp"))
                .map_err(|e| e.to_string())?;
            serde_json::to_value(items).map_err(|e| e.to_string())?
        }
        "rj_home_queue_clear" => {
            let dry_run = args
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if dry_run {
                let count = state
                    .store
                    .list_queue(scope)
                    .map_err(|e| e.to_string())?
                    .len();
                json!({ "dry_run": true, "would_clear": count })
            } else {
                let cleared = state.store.clear_queue(scope).map_err(|e| e.to_string())?;
                json!({ "cleared": cleared })
            }
        }
        "rj_home_playlist_list" => {
            let lists = state.store.list_playlists().map_err(|e| e.to_string())?;
            serde_json::to_value(lists).map_err(|e| e.to_string())?
        }
        "rj_home_playlist_add" => {
            let playlist = args
                .get("playlist")
                .and_then(Value::as_str)
                .ok_or_else(|| "playlist is required".to_string())?;
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "query is required".to_string())?;
            let outcome = state
                .youtube
                .search(q, 5)
                .await
                .map_err(|e| e.to_string())?;
            let first = outcome
                .tracks
                .first()
                .ok_or_else(|| format!("no results for '{q}'"))?;
            let (summary, added) = state
                .store
                .add_tracks_to_playlist(playlist, std::slice::from_ref(first))
                .map_err(|e| e.to_string())?;
            json!({ "playlist": summary, "added": added })
        }
        "rj_home_playlist_play" => {
            let playlist = args
                .get("playlist")
                .and_then(Value::as_str)
                .ok_or_else(|| "playlist is required".to_string())?;
            let mode = match args.get("mode").and_then(Value::as_str) {
                Some("random" | "shuffle") => PlaylistPlayMode::Random,
                _ => PlaylistPlayMode::Sequential,
            };
            let (summary, tracks) = state
                .store
                .ordered_playlist_tracks(playlist, mode)
                .map_err(|e| e.to_string())?;
            state.store.clear_queue(scope).map_err(|e| e.to_string())?;
            let queued = state
                .store
                .enqueue(scope, &tracks, Some("mcp-playlist"))
                .map_err(|e| e.to_string())?;
            json!({ "playlist": summary, "mode": mode, "queued": queued })
        }
        other => return Err(format!("unknown tool: {other}")),
    };

    Ok(json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&payload).unwrap_or_default()
        }]
    }))
}

pub fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "rj_home_status",
            "description": "Get current playback state, queued tracks, and recent history.",
            "inputSchema": {
                "type": "object",
                "properties": { "scope": { "type": "string" } }
            },
            "annotations": { "readOnlyHint": true, "idempotentHint": true }
        },
        {
            "name": "rj_home_search",
            "description": "Search YouTube tracks without modifying playback state.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                }
            },
            "annotations": { "readOnlyHint": true, "idempotentHint": true }
        },
        {
            "name": "rj_home_play",
            "description": "Queue a track at the front for immediate Alexa playback.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "scope": { "type": "string" },
                    "replace_queue": { "type": "boolean" }
                }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        },
        {
            "name": "rj_home_queue_add",
            "description": "Append a YouTube track to the playback queue.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "scope": { "type": "string" }
                }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        },
        {
            "name": "rj_home_queue_clear",
            "description": "Clear queued tracks for a scope (supports dry_run).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true }
        },
        {
            "name": "rj_home_playlist_list",
            "description": "List all saved playlists and their track counts.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true, "idempotentHint": true }
        },
        {
            "name": "rj_home_playlist_add",
            "description": "Search YouTube and add a song to a named playlist (auto-creates if missing).",
            "inputSchema": {
                "type": "object",
                "required": ["playlist", "query"],
                "properties": {
                    "playlist": { "type": "string" },
                    "query": { "type": "string" }
                }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        },
        {
            "name": "rj_home_playlist_play",
            "description": "Load a named playlist into the queue in sequential or random order.",
            "inputSchema": {
                "type": "object",
                "required": ["playlist"],
                "properties": {
                    "playlist": { "type": "string" },
                    "mode": { "type": "string", "enum": ["sequential", "random"] },
                    "scope": { "type": "string" }
                }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false }
        }
    ])
}

fn is_allowed_local_origin(origin: &str) -> bool {
    let Ok(parsed) = url::Url::parse(origin) else {
        return false;
    };
    let Some(raw_host) = parsed.host_str() else {
        return false;
    };
    let host = raw_host.to_ascii_lowercase();
    host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host.ends_with(".home.arpa")
        || host.ends_with(".ts.net")
        || host.rsplit('.').next() == Some("local")
}
