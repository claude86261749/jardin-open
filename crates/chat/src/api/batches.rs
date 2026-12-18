//! Batches: importing an `aistudio-batch/1` archive, its settings, starting and pausing it, and
//! exporting the results sealed with the same key (which is never stored).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use axum::Json;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use jardin_core::{ApiError, ApiResult};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{App, JsonBody, internal};
use crate::batch;
use crate::settings::merge_settings;
use crate::store::{Role, Status};
use crate::util::{py, utc_isoformat};

fn no_batch() -> ApiError {
    ApiError::not_found("No such batch")
}

pub(super) async fn import(app: App, headers: HeaderMap, body: Bytes) -> ApiResult<Json<Value>> {
    let key = headers
        .get("x-batch-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();
    if key.is_empty() {
        return Err(ApiError::bad_request("The batch key is missing"));
    }
    // The switch labels read from AI Studio, which a batch's tools turn on or off.
    let first = app.providers.default_provider().clone();
    let caps = app.store.kv(&first.caps_key()).unwrap_or(json!({}));
    let switches: BTreeSet<String> = caps
        .get("by_model")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.values())
        .flat_map(|m| {
            m.get("controls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter(|c| c.get("kind").and_then(Value::as_str) == Some("switch"))
        .filter_map(|c| c.get("label").and_then(Value::as_str).map(str::to_string))
        .collect();
    let switches: Vec<String> = switches.into_iter().collect();
    let parsed = batch::parse(&body, &key, &switches).map_err(|e| ApiError::bad_request(e.0))?;
    let settings = merge_settings(
        &Value::Object(app.defaults(first.id())),
        &Value::Object(parsed.settings.clone()),
    );
    let title = parsed
        .manifest
        .get("title")
        .filter(|t| jardin_core::json::truthy(Some(t)))
        .map(py::py_str)
        .unwrap_or_else(|| parsed.root.clone());
    let b = app
        .store
        .batch_add(
            &parsed.root,
            &title,
            &parsed.manifest,
            &parsed.warnings,
            &body,
            &settings,
        )
        .map_err(internal)?;
    // Nothing runs until the batch is started, so its settings can be reviewed first.
    for conv in &parsed.conversations {
        let chat = app
            .store
            .chat_create(&conv.id, &settings, Some(&b.id), Some(&conv.id), 1)
            .map_err(internal)?;
        let mut files = Vec::with_capacity(conv.attachments.len());
        for a in &conv.attachments {
            files.push(
                app.store
                    .file_add(&a.name, &a.mime, &a.data, "batch")
                    .map_err(internal)?
                    .id,
            );
        }
        app.store
            .message_add(
                &chat.id,
                Role::User,
                &conv.message,
                &files,
                Status::Sent,
                &Map::new(),
            )
            .map_err(internal)?;
        app.store
            .message_add(&chat.id, Role::Model, "", &[], Status::Held, &Map::new())
            .map_err(internal)?;
    }
    app.ui.chats();
    app.ui.batch(&b.id);
    Ok(Json(app.ui.batch_summary(&b)))
}

#[derive(Deserialize)]
pub(super) struct BatchPatch {
    settings: Option<Map<String, Value>>,
    title: Option<String>,
}

pub(super) async fn update(
    app: App,
    Path(bid): Path<String>,
    JsonBody(body): JsonBody<BatchPatch>,
) -> ApiResult<Json<Value>> {
    app.store
        .batch(&bid)
        .map_err(internal)?
        .ok_or_else(no_batch)?;
    if let Some(title) = body.title.filter(|t| !t.is_empty()) {
        app.store.batch_set_title(&bid, &title).map_err(internal)?;
    }
    if let Some(s) = body.settings {
        // The batch's settings apply to every chat in it, replacing each chat's own.
        app.store
            .batch_set_settings(&bid, &merge_settings(&Value::Null, &Value::Object(s)))
            .map_err(internal)?;
        app.ui.chats();
    }
    app.ui.batch(&bid);
    read(app, Path(bid)).await
}

pub(super) async fn start(app: App, Path(bid): Path<String>) -> ApiResult<Json<Value>> {
    app.store
        .batch(&bid)
        .map_err(internal)?
        .ok_or_else(no_batch)?;
    let ids = app
        .store
        .batch_move(&bid, &[Status::Held], Status::Queued)
        .map_err(internal)?;
    for id in &ids {
        app.ui
            .message(app.store.message(id).map_err(internal)?.as_ref());
    }
    app.runner.poke();
    Ok(Json(json!({"started": ids.len()})))
}

/// Holds everything in the batch that hasn't started; a run in progress finishes.
pub(super) async fn pause(app: App, Path(bid): Path<String>) -> ApiResult<Json<Value>> {
    app.store
        .batch(&bid)
        .map_err(internal)?
        .ok_or_else(no_batch)?;
    let ids = app
        .store
        .batch_move(&bid, &[Status::Queued, Status::Retrying], Status::Held)
        .map_err(internal)?;
    for id in &ids {
        app.ui
            .message(app.store.message(id).map_err(internal)?.as_ref());
    }
    Ok(Json(json!({"paused": ids.len()})))
}

pub(super) async fn read(app: App, Path(bid): Path<String>) -> ApiResult<Json<Value>> {
    let b = app
        .store
        .batch(&bid)
        .map_err(internal)?
        .ok_or_else(no_batch)?;
    let ids: Vec<String> = app
        .store
        .batch_chats(&bid)
        .map_err(internal)?
        .into_iter()
        .map(|c| c.id)
        .collect();
    let mut v = app.ui.batch_summary(&b);
    v["manifest"] = b.manifest.clone();
    v["settings"] = Value::Object(b.settings.clone());
    v["chats"] = json!(app.store.chat_summaries(Some(&ids)).map_err(internal)?);
    Ok(Json(v))
}

static FENCED_JSON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```(?:json)?\s*\n(.*?)\n```").unwrap());

/// The JSON in an answer: the whole text, a fenced block, or the outermost `{...}` / `[...]`.
pub fn parse_json(text: &str) -> Option<Value> {
    let mut candidates = vec![text.trim().to_string()];
    candidates.extend(FENCED_JSON.captures_iter(text).map(|c| c[1].to_string()));
    for (open, close) in [('{', '}'), ('[', ']')] {
        if let (Some(i), Some(j)) = (text.find(open), text.rfind(close)) {
            if i < j {
                candidates.push(text[i..=j].to_string());
            }
        }
    }
    candidates.iter().find_map(|c| serde_json::from_str(c).ok())
}

/// Each conversation's result (its first answer), and how many are still to run.
fn results(app: &App, bid: &str) -> ApiResult<(BTreeMap<String, Value>, usize)> {
    let mut out = BTreeMap::new();
    let mut pending = 0;
    for chat in app.store.batch_chats(bid).map_err(internal)? {
        let answer = app
            .store
            .messages(&chat.id)
            .map_err(internal)?
            .into_iter()
            .find(|m| m.role == Role::Model);
        let Some(answer) = answer.filter(|a| !a.status.pending()) else {
            pending += 1;
            continue;
        };
        let meta = &answer.meta;
        let done = answer.status == Status::Done;
        let text = if done {
            answer.text.clone()
        } else {
            String::new()
        };
        let plain = meta
            .get("plain")
            .filter(|p| jardin_core::json::truthy(Some(p)))
            .map(py::py_str)
            .unwrap_or_default();
        let truthy_json = |v: Option<Value>| v.filter(|v| jardin_core::json::truthy(Some(v)));
        let parsed = truthy_json(if plain.is_empty() {
            None
        } else {
            parse_json(&plain)
        })
        .or_else(|| {
            if text.is_empty() {
                None
            } else {
                parse_json(&text)
            }
        })
        .unwrap_or(Value::Null);
        let at = meta
            .get("at")
            .and_then(Value::as_f64)
            .filter(|t| *t != 0.0)
            .unwrap_or(answer.updated);
        let controls = crate::settings::controls(&chat.settings);
        let result = batch::result_json(
            done,
            &text,
            parsed,
            if done {
                None
            } else {
                Some(
                    answer
                        .error
                        .clone()
                        .filter(|e| !e.is_empty())
                        .unwrap_or_else(|| answer.status.as_str().into()),
                )
            },
            py::or(meta.get("model"), chat.settings.get("model"))
                .cloned()
                .unwrap_or(Value::Null),
            py::or(meta.get("thinking"), controls.get("select:Thinking Level"))
                .cloned()
                .unwrap_or(Value::Null),
            answer.tries,
            meta.get("ms").cloned().unwrap_or(Value::Null),
            utc_isoformat(at),
            &plain,
            meta.get("warnings")
                .filter(|w| jardin_core::json::truthy(Some(w)))
                .cloned()
                .unwrap_or(json!([])),
            meta.get("thoughts")
                .filter(|t| jardin_core::json::truthy(Some(t)))
                .cloned()
                .unwrap_or(Value::Null),
        );
        out.insert(chat.batch_conv.clone().unwrap_or_default(), result);
    }
    Ok((out, pending))
}

#[derive(Deserialize)]
pub(super) struct KeyBody {
    key: String,
}

pub(super) async fn export(
    app: App,
    Path(bid): Path<String>,
    JsonBody(body): JsonBody<KeyBody>,
) -> ApiResult<Response> {
    app.store
        .batch(&bid)
        .map_err(internal)?
        .ok_or_else(no_batch)?;
    let (results, pending) = results(&app, &bid)?;
    let archive = app.store.batch_archive(&bid).map_err(internal)?;
    let mtime = app.store.now().max(0.0) as u64;
    let (root, sealed) =
        batch::export(&archive, body.key.trim(), &results, mtime).map_err(|e| {
            ApiError::bad_request(format!(
                "{e} The key must be the one the batch was imported with."
            ))
        })?;
    let mut resp = sealed.into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!(
        "attachment; filename=\"{root}-results.tar.gz.enc\""
    )) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert("x-results", HeaderValue::from(results.len()));
    h.insert("x-pending", HeaderValue::from(pending));
    h.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("X-Results, X-Pending"),
    );
    Ok(resp)
}

pub(super) async fn retry_failed(app: App, Path(bid): Path<String>) -> ApiResult<Json<Value>> {
    let mut n = 0;
    for chat in app.store.batch_chats(&bid).map_err(internal)? {
        let answer = app
            .store
            .messages(&chat.id)
            .map_err(internal)?
            .into_iter()
            .find(|m| m.role == Role::Model);
        if let Some(a) = answer.filter(|a| matches!(a.status, Status::Failed | Status::Cancelled)) {
            app.runner.retry_now(&a.id).await;
            n += 1;
        }
    }
    Ok(Json(json!({"retried": n})))
}

pub(super) async fn cancel(app: App, Path(bid): Path<String>) -> ApiResult<Json<Value>> {
    let mut n = 0;
    for chat in app.store.batch_chats(&bid).map_err(internal)? {
        for m in app.store.messages(&chat.id).map_err(internal)? {
            if m.role == Role::Model && m.status.pending() {
                app.runner.cancel(&m.id).await;
                n += 1;
            }
        }
    }
    Ok(Json(json!({"cancelled": n})))
}

pub(super) async fn remove(app: App, Path(bid): Path<String>) -> ApiResult<Json<Value>> {
    let mut ids = Vec::new();
    for c in app.store.batch_chats(&bid).map_err(internal)? {
        ids.extend(
            app.store
                .messages(&c.id)
                .map_err(internal)?
                .into_iter()
                .map(|m| m.id),
        );
    }
    app.runner.cancel_if_running(&ids);
    app.store.batch_delete(&bid).map_err(internal)?;
    app.ui.send(json!({"type": "batch_deleted", "id": bid}));
    app.ui.chats();
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_in_answers() {
        assert_eq!(parse_json(" {\"ok\": true} "), Some(json!({"ok": true})));
        assert_eq!(
            parse_json("Here:\n```json\n[1, 2]\n```\nDone"),
            Some(json!([1, 2]))
        );
        assert_eq!(
            parse_json("The answer is {\"a\": {\"b\": 1}} as asked"),
            Some(json!({"a": {"b": 1}}))
        );
        assert_eq!(parse_json("no json here"), None);
    }
}
