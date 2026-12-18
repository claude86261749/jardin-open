//! The chat side's HTTP routes, as the Python server answered them: the same paths, JSON shapes,
//! status codes and error texts (`{"detail": "..."}`), so the UI and the end-to-end tests see
//! the same server.
//!
//! - `chats`: `/api/bootstrap`, `/api/chats*`, `/api/messages*`
//! - `files`: `/api/files*`, with the sandboxed inline view
//! - `settings`: `/api/runner-settings`, `/api/defaults`, `/api/scan`, `/api/page-config*`
//! - `diag`: `/api/debug`, `/api/stats`, `/api/usage`, `/api/limits*`, `/api/probe`, `/api/tab*`
//! - `batches`: `/api/batches*`
//! - `skills`: `/api/skills*`
//!
//! Who may call them (the host and origin checks, sign-in) is the server's middleware.

mod batches;
mod chats;
mod diag;
mod files;
mod settings;
mod skills;

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::extract::{FromRequest, Request};
use axum::routing::{get, post, put};
use jardin_core::{ApiError, ApiResult};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::app::ChatApp;
use crate::extension::RunError;
use crate::store::{Chat, Message};

pub(crate) type App = axum::extract::State<Arc<ChatApp>>;

/// A JSON body; a body that isn't one, or not of the right shape, is a 422 as FastAPI answered.
pub(crate) struct JsonBody<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for JsonBody<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|e| ApiError::unprocessable(format!("Couldn't read the request: {e}")))?;
        serde_json::from_slice(&bytes)
            .map(JsonBody)
            .map_err(|e| ApiError::unprocessable(format!("The request body isn't valid: {e}")))
    }
}

/// Query parameters, read by hand so a bad one is a 422 with words, as FastAPI answered.
pub(crate) type QueryMap = axum::extract::Query<HashMap<String, String>>;

pub(crate) fn query_int(q: &HashMap<String, String>, key: &str, default: i64) -> ApiResult<i64> {
    match q.get(key) {
        None => Ok(default),
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| ApiError::unprocessable(format!("{key} must be a whole number"))),
    }
}

/// FastAPI's reading of a boolean query parameter.
pub(crate) fn query_bool(q: &HashMap<String, String>, key: &str) -> ApiResult<bool> {
    match q.get(key).map(|v| v.trim().to_ascii_lowercase()) {
        None => Ok(false),
        Some(v) if ["1", "true", "on", "yes", "y", "t"].contains(&v.as_str()) => Ok(true),
        Some(v) if ["0", "false", "off", "no", "n", "f"].contains(&v.as_str()) => Ok(false),
        Some(_) => Err(ApiError::unprocessable(format!(
            "{key} must be true or false"
        ))),
    }
}

pub(crate) fn internal(e: anyhow::Error) -> ApiError {
    ApiError::internal(format!("{e:#}"))
}

/// A site that couldn't be driven: 503 with what went wrong.
pub(crate) fn unavailable(e: RunError) -> ApiError {
    ApiError::new(http::StatusCode::SERVICE_UNAVAILABLE, e.message)
}

impl ChatApp {
    pub(crate) fn get_chat(&self, id: &str) -> ApiResult<Chat> {
        self.store
            .chat(id)
            .map_err(internal)?
            .ok_or_else(|| ApiError::not_found("No such chat"))
    }

    pub(crate) fn get_message(&self, id: &str) -> ApiResult<Message> {
        self.store
            .message(id)
            .map_err(internal)?
            .ok_or_else(|| ApiError::not_found("No such message"))
    }

    /// The defaults for a site's new chats.
    pub(crate) fn defaults(&self, provider: &str) -> Map<String, Value> {
        let p = self.providers.get(provider);
        let mut d = crate::settings::merge_settings(
            &self.store.kv(&p.defaults_key()).unwrap_or(Value::Null),
            &Value::Null,
        );
        d.insert("provider".into(), Value::String(provider.into()));
        d
    }

    /// A starting chat's skills become a copy of their text: they can't change later.
    pub(crate) fn with_skills(
        &self,
        mut settings: Map<String, Value>,
    ) -> ApiResult<Map<String, Value>> {
        let ids: Vec<Value> = settings
            .get("skills")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let snap = self
            .skills
            .snapshot(&ids)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        settings.insert("skills".into(), Value::Array(snap));
        Ok(settings)
    }
}

/// The chat side's routes.
pub fn routes(app: Arc<ChatApp>) -> Router {
    // Uploads and batch archives can be large; the Python server took any size.
    let big = DefaultBodyLimit::disable();
    Router::new()
        .route("/api/bootstrap", get(chats::bootstrap))
        .route("/api/chats", post(chats::create))
        .route(
            "/api/chats/{chat_id}",
            get(chats::read).patch(chats::update).delete(chats::remove),
        )
        .route("/api/chats/{chat_id}/messages", post(chats::send))
        .route("/api/messages/{msg_id}/edit", post(chats::edit))
        .route("/api/messages/{msg_id}/regenerate", post(chats::regenerate))
        .route("/api/messages/{msg_id}/fork", post(chats::fork))
        .route("/api/messages/{msg_id}/cancel", post(chats::cancel))
        .route("/api/messages/{msg_id}/retry", post(chats::retry))
        .route(
            "/api/files",
            post(files::upload).get(files::recent).layer(big),
        )
        .route(
            "/api/files/{fid}",
            get(files::download).delete(files::forget),
        )
        .route(
            "/api/runner-settings",
            get(settings::get_runner).put(settings::put_runner),
        )
        .route("/api/defaults", put(settings::put_defaults))
        .route("/api/scan", post(settings::scan))
        .route("/api/page-config", get(settings::get_page_config))
        .route(
            "/api/page-config/reload",
            post(settings::reload_page_config),
        )
        .route("/api/debug", get(diag::debug))
        .route("/api/stats", get(diag::stats))
        .route("/api/usage", get(diag::usage))
        .route("/api/limits/{provider}/clear", post(diag::clear_limit))
        .route("/api/probe", post(diag::probe))
        .route("/api/tab/focus", post(diag::focus))
        .route("/api/batches", post(batches::import).layer(big))
        .route(
            "/api/batches/{bid}",
            get(batches::read)
                .patch(batches::update)
                .delete(batches::remove),
        )
        .route("/api/batches/{bid}/start", post(batches::start))
        .route("/api/batches/{bid}/pause", post(batches::pause))
        .route("/api/batches/{bid}/export", post(batches::export))
        .route(
            "/api/batches/{bid}/retry-failed",
            post(batches::retry_failed),
        )
        .route("/api/batches/{bid}/cancel", post(batches::cancel))
        .route("/api/skills", get(skills::list).post(skills::add))
        .route(
            "/api/skills/{sid}",
            get(skills::read).delete(skills::remove),
        )
        .with_state(app)
}

#[cfg(test)]
mod tests;
