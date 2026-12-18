//! Settings: Settings › Runner, the defaults for new chats, reading a site's run settings, and
//! the extension's selector overrides.

use axum::Json;
use jardin_core::{ApiError, ApiResult};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{App, JsonBody, internal, unavailable};
use crate::settings::merge_settings;
use crate::store::Status;

pub(super) async fn get_runner(app: App) -> Json<Value> {
    Json(app.runner.config().to_json())
}

pub(super) async fn put_runner(
    app: App,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> ApiResult<Json<Value>> {
    let old = app.runner.config();
    let cfg = old.update(&body).map_err(ApiError::bad_request)?;
    app.store.kv_set("runner", &cfg).map_err(internal)?;
    if cfg.chat_account != old.chat_account {
        // Messages waiting for another account's limit can run on this one now.
        let limits = app.runner.active_limits(&cfg, None);
        let now = app.store.now();
        for m in app
            .store
            .messages_with_status(&[Status::Retrying])
            .map_err(internal)?
        {
            let chat = app.store.chat(&m.chat_id).map_err(internal)?;
            let provider = chat
                .as_ref()
                .map(|c| app.providers.of_settings(&c.settings).id())
                .unwrap_or("aistudio");
            if m.error_kind.as_deref() == Some("limit") && !limits.contains_key(provider) {
                let patch = crate::store::MessagePatch::default().next_try_at(Some(now));
                app.store.message_update(&m.id, patch).map_err(internal)?;
            }
        }
        tracing::info!("chats run as Google account {} now", cfg.chat_account);
    }
    app.runner.poke();
    app.config_changed(&cfg);
    let json = cfg.to_json();
    app.ui.send(json!({"type": "runner", "runner": json}));
    app.runner.push_status();
    Ok(Json(json))
}

pub(super) async fn put_defaults(
    app: App,
    JsonBody(body): JsonBody<Map<String, Value>>,
) -> ApiResult<Json<Value>> {
    let p = app.providers.of_settings(&body).clone();
    let mut d = merge_settings(&Value::Null, &Value::Object(body));
    d.insert("provider".into(), json!(p.id()));
    app.store.kv_set(&p.defaults_key(), &d).map_err(internal)?;
    app.ui.caps();
    Ok(Json(app.store.kv(&p.defaults_key()).unwrap_or(Value::Null)))
}

#[derive(Deserialize)]
pub(super) struct ScanRequest {
    model: Option<String>,
    #[serde(default)]
    models: bool,
    #[serde(default)]
    provider: Option<String>,
}

pub(super) async fn scan(
    app: App,
    JsonBody(body): JsonBody<ScanRequest>,
) -> ApiResult<Json<Value>> {
    let p = app
        .providers
        .get(body.provider.as_deref().unwrap_or("aistudio"))
        .clone();
    let caps = app
        .runner
        .scan(body.model.as_deref(), body.models, p.id())
        .await
        .map_err(unavailable)?;
    Ok(Json(
        json!({"capabilities": caps, "defaults": app.store.kv(&p.defaults_key()), "provider": p.id(),
                   "providers": app.ui.providers_info()}),
    ))
}

pub(super) async fn get_page_config(app: App) -> Json<Value> {
    Json(app.page_config())
}

/// Sends the selector overrides to the extension again, after editing page-config.json.
pub(super) async fn reload_page_config(app: App) -> Json<Value> {
    let cfg = app.page_config();
    app.bridge.push(json!({"type": "config", "config": cfg}));
    Json(cfg)
}
