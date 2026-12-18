//! The HTTP routes of the Tools tab, `/api/tools*` (and `/api/functions`), with the bodies
//! and answers the Python server had.

use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use jardin_core::{ApiError, ApiResult};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::registry::{NEW_FILE, Tools};

type Json = axum::Json<Value>;

/// Every `/api/tools*` route, and `GET /api/functions`.
pub fn routes(tools: Arc<Tools>) -> Router {
    Router::new()
        .route("/api/functions", get(list))
        .route("/api/tools", get(list))
        .route("/api/tools/config", put(set_config))
        .route(
            "/api/tools/files/{name}",
            get(read_file).put(write_file).delete(delete_file),
        )
        .route("/api/tools/test", post(test))
        .with_state(tools)
}

/// A JSON body, or 422 with what was wrong (as FastAPI answered a body it couldn't read).
/// An empty body counts as `{}`.
fn body<T: DeserializeOwned>(bytes: &Bytes) -> ApiResult<T> {
    let text = if bytes.iter().all(u8::is_ascii_whitespace) {
        &b"{}"[..]
    } else {
        &bytes[..]
    };
    serde_json::from_slice(text)
        .map_err(|e| ApiError::unprocessable(format!("The request body isn't valid: {e}")))
}

async fn list(State(tools): State<Arc<Tools>>) -> Json {
    axum::Json(tools.blocking(|t| t.public()).await)
}

#[derive(Deserialize)]
struct ConfigBody {
    #[serde(default)]
    disabled: Option<Vec<String>>,
    #[serde(default)]
    settings: Option<Map<String, Value>>,
}

async fn set_config(State(tools): State<Arc<Tools>>, bytes: Bytes) -> ApiResult<Json> {
    let b: ConfigBody = body(&bytes)?;
    if let Some(Some((k, _))) = b
        .settings
        .as_ref()
        .map(|s| s.iter().find(|(_, v)| !v.is_object() && !v.is_null()))
    {
        return Err(ApiError::unprocessable(format!(
            "The request body isn't valid: settings.{k} must be an object"
        )));
    }
    tools
        .blocking(move |t| {
            t.update_config(b.disabled, b.settings)
                .map_err(ApiError::bad_request)?;
            Ok(axum::Json(t.changed()))
        })
        .await
}

async fn read_file(State(tools): State<Arc<Tools>>, Path(name): Path<String>) -> ApiResult<Json> {
    let source = tools.read_file(&name)?;
    Ok(axum::Json(json!({"name": name, "source": source})))
}

#[derive(Deserialize)]
struct SourceBody {
    #[serde(default)]
    source: Option<String>,
}

async fn write_file(
    State(tools): State<Arc<Tools>>,
    Path(name): Path<String>,
    bytes: Bytes,
) -> ApiResult<Json> {
    let b: SourceBody = body(&bytes)?;
    tools
        .blocking(move |t| {
            let source = match b.source {
                Some(s) => s,
                None => {
                    if t.file_path(&name)?.exists() {
                        return Err(ApiError::conflict(format!("{name} already exists")));
                    }
                    NEW_FILE.to_string()
                }
            };
            let saved = t.write_file(&name, &source)?;
            Ok(axum::Json(
                json!({"error": saved.error, "functions": saved.functions, "tools": t.changed()}),
            ))
        })
        .await
}

async fn delete_file(State(tools): State<Arc<Tools>>, Path(name): Path<String>) -> ApiResult<Json> {
    tools
        .blocking(move |t| {
            t.delete_file(&name)?;
            Ok(axum::Json(t.changed()))
        })
        .await
}

#[derive(Deserialize)]
struct TestBody {
    name: String,
    #[serde(default)]
    args: Option<Map<String, Value>>,
}

/// Runs a function as the model would, in a test session of its own (its own browser
/// session and sandbox workspace, the chat id `tools-test`).
async fn test(State(tools): State<Arc<Tools>>, bytes: Bytes) -> ApiResult<Json> {
    let b: TestBody = body(&bytes)?;
    let args = Value::Object(b.args.unwrap_or_default());
    Ok(axum::Json(
        tools
            .call(&b.name, args, tools.function_timeout(), "tools-test")
            .await,
    ))
}
