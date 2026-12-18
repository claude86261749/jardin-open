//! Chats and messages: the sidebar's data, sending, editing, regenerating, forking, cancelling.

use axum::Json;
use axum::extract::Path;
use jardin_core::{ApiError, ApiResult};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{App, JsonBody, internal};
use crate::settings::{RunnerSettings, merge_settings};
use crate::skills::ids_of;
use crate::store::{MessagePatch, PublicFile, Role, Status};

pub(super) async fn bootstrap(app: App) -> ApiResult<Json<Value>> {
    let batches: Vec<Value> = app
        .store
        .batches()
        .map_err(internal)?
        .iter()
        .map(|b| app.ui.batch_summary(b))
        .collect();
    let first = app.providers.default_provider();
    Ok(Json(json!({
        "chats": app.store.chat_summaries(None).map_err(internal)?,
        "batches": batches,
        "capabilities": app.store.kv(&first.caps_key()),
        "defaults": app.store.kv(&first.defaults_key()),
        "providers": app.ui.providers_info(),
        "runner": app.runner.config().to_json(),
        "runnerDefaults": RunnerSettings::defaults_json(),
        "status": app.runner.status(),
        "hot": app.runner.hot_chats(),
        "functions": app.functions.public(),
        "skills": app.skills.list(),
    })))
}

#[derive(Deserialize)]
pub(super) struct NewChat {
    title: Option<String>,
    settings: Option<Map<String, Value>>,
}

pub(super) async fn create(app: App, JsonBody(body): JsonBody<NewChat>) -> ApiResult<Json<Value>> {
    let given = Value::Object(body.settings.unwrap_or_default());
    let provider = app
        .providers
        .of_settings(given.as_object().unwrap_or(&Map::new()))
        .id();
    let settings = app.with_skills(merge_settings(
        &Value::Object(app.defaults(provider)),
        &given,
    ))?;
    let title = body
        .title
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "New chat".into());
    let chat = app
        .store
        .chat_create(&title, &settings, None, None, 0)
        .map_err(internal)?;
    app.ui.chat(&chat.id);
    Ok(Json(json!(chat)))
}

pub(super) async fn read(app: App, Path(chat_id): Path<String>) -> ApiResult<Json<Value>> {
    let chat = app.get_chat(&chat_id)?;
    let messages: Vec<Value> = app
        .store
        .messages(&chat_id)
        .map_err(internal)?
        .iter()
        .map(|m| app.ui.public_message(m))
        .collect();
    let mut v = json!(chat);
    v["messages"] = Value::Array(messages);
    Ok(Json(v))
}

#[derive(Deserialize)]
pub(super) struct ChatPatch {
    title: Option<String>,
    settings: Option<Map<String, Value>>,
}

pub(super) async fn update(
    app: App,
    Path(chat_id): Path<String>,
    JsonBody(body): JsonBody<ChatPatch>,
) -> ApiResult<Json<Value>> {
    let chat = app.get_chat(&chat_id)?;
    let settings = match body.settings {
        None => None,
        Some(s) => {
            let mut s = merge_settings(&Value::Null, &Value::Object(s));
            // Skills are chosen when a chat starts and stay as they were then.
            let new_ids = ids_of(s.get("skills"));
            if s.contains_key("skills") && new_ids != ids_of(chat.settings.get("skills")) {
                if !app.store.messages(&chat_id).map_err(internal)?.is_empty() {
                    return Err(ApiError::bad_request(
                        "Skills are chosen when a chat starts and can't be changed later. Fork the chat or start a new one",
                    ));
                }
                s = app.with_skills(s)?;
            } else {
                let kept = chat
                    .settings
                    .get("skills")
                    .filter(|v| jardin_core::json::truthy(Some(v)))
                    .cloned();
                s.insert("skills".into(), kept.unwrap_or(json!([])));
            }
            Some(s)
        }
    };
    let chat = if body.title.is_some() || settings.is_some() {
        app.store
            .chat_update(&chat_id, body.title.as_deref(), settings.as_ref())
            .map_err(internal)?
    } else {
        Some(chat)
    };
    app.ui.chat(&chat_id);
    Ok(Json(json!(chat)))
}

pub(super) async fn remove(app: App, Path(chat_id): Path<String>) -> ApiResult<Json<Value>> {
    let chat = app.get_chat(&chat_id)?;
    let ids: Vec<String> = app
        .store
        .messages(&chat_id)
        .map_err(internal)?
        .into_iter()
        .map(|m| m.id)
        .collect();
    app.runner.cancel_if_running(&ids);
    app.store.chat_delete(&chat_id).map_err(internal)?;
    app.functions.forget_chat(&chat_id).await;
    app.ui.send(json!({"type": "chat_deleted", "id": chat_id}));
    if let Some(b) = &chat.batch_id {
        app.ui.batch(b);
    }
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub(super) struct NewMessage {
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
}

/// The first line of a message, as a chat's title.
fn title_of(text: &str) -> String {
    let first = text
        .trim()
        .split([
            '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
            '\u{2029}',
        ])
        .next()
        .unwrap_or("");
    let short: String = first.chars().take(60).collect();
    if first.chars().count() > 60 {
        format!("{short}…")
    } else {
        short
    }
}

fn queue_answer(app: &App, chat_id: &str) -> ApiResult<crate::store::Message> {
    app.store
        .message_add(chat_id, Role::Model, "", &[], Status::Queued, &Map::new())
        .map_err(internal)
}

pub(super) async fn send(
    app: App,
    Path(chat_id): Path<String>,
    JsonBody(body): JsonBody<NewMessage>,
) -> ApiResult<Json<Value>> {
    let chat = app.get_chat(&chat_id)?;
    if body.text.trim().is_empty() && body.attachments.is_empty() {
        return Err(ApiError::bad_request("The message is empty"));
    }
    for fid in &body.attachments {
        if app.store.file(fid).map_err(internal)?.is_none() {
            return Err(ApiError::bad_request(format!("Unknown file {fid}")));
        }
    }
    let user = app
        .store
        .message_add(
            &chat_id,
            Role::User,
            &body.text,
            &body.attachments,
            Status::Sent,
            &Map::new(),
        )
        .map_err(internal)?;
    if chat.batch_id.is_none() {
        app.store.files_used(&body.attachments).map_err(internal)?;
    }
    let answer = queue_answer(&app, &chat_id)?;
    if chat.title == "New chat" && !body.text.trim().is_empty() {
        app.store
            .chat_update(&chat_id, Some(&title_of(&body.text)), None)
            .map_err(internal)?;
    }
    app.ui.message(Some(&user));
    app.ui.message(Some(&answer));
    app.runner.poke();
    Ok(Json(
        json!({"user": app.ui.public_message(&user), "answer": app.ui.public_message(&answer)}),
    ))
}

pub(super) async fn edit(
    app: App,
    Path(msg_id): Path<String>,
    JsonBody(body): JsonBody<NewMessage>,
) -> ApiResult<Json<Value>> {
    let m = app.get_message(&msg_id)?;
    if m.role != Role::User {
        return Err(ApiError::bad_request(
            "Only your own messages can be edited",
        ));
    }
    if body.text.trim().is_empty() && body.attachments.is_empty() {
        return Err(ApiError::bad_request("The message is empty"));
    }
    let later: Vec<String> = app
        .store
        .messages(&m.chat_id)
        .map_err(internal)?
        .into_iter()
        .filter(|x| x.seq > m.seq)
        .map(|x| x.id)
        .collect();
    app.runner.cancel_if_running(&later);
    app.store
        .messages_delete_after(&m.chat_id, m.seq)
        .map_err(internal)?;
    let patch = MessagePatch {
        text: Some(body.text),
        attachments: Some(body.attachments),
        ..Default::default()
    };
    app.store.message_update(&msg_id, patch).map_err(internal)?;
    let answer = queue_answer(&app, &m.chat_id)?;
    app.ui.send(json!({"type": "chat_reload", "id": m.chat_id}));
    app.ui.chat(&m.chat_id);
    app.runner.poke();
    Ok(Json(app.ui.public_message(&answer)))
}

pub(super) async fn regenerate(app: App, Path(msg_id): Path<String>) -> ApiResult<Json<Value>> {
    let m = app.get_message(&msg_id)?;
    if m.role != Role::Model {
        return Err(ApiError::bad_request("Only answers can be regenerated"));
    }
    let later: Vec<String> = app
        .store
        .messages(&m.chat_id)
        .map_err(internal)?
        .into_iter()
        .filter(|x| x.seq >= m.seq)
        .map(|x| x.id)
        .collect();
    app.runner.cancel_if_running(&later);
    app.store
        .messages_delete_after(&m.chat_id, m.seq - 1)
        .map_err(internal)?;
    let answer = queue_answer(&app, &m.chat_id)?;
    app.ui.send(json!({"type": "chat_reload", "id": m.chat_id}));
    app.ui.chat(&m.chat_id);
    app.runner.poke();
    Ok(Json(app.ui.public_message(&answer)))
}

/// A new chat with this conversation up to here. At an answer, the copy ends with that answer.
/// At your own message, it ends just before it and the message comes back as the new chat's
/// draft, to change and send there (like editing, but the original chat stays).
pub(super) async fn fork(app: App, Path(msg_id): Path<String>) -> ApiResult<Json<Value>> {
    let m = app.get_message(&msg_id)?;
    let chat = app.get_chat(&m.chat_id)?;
    if m.role == Role::Model && !matches!(m.status, Status::Done | Status::Cancelled) {
        return Err(ApiError::bad_request(
            "Only a finished answer can be forked",
        ));
    }
    let upto = if m.role == Role::Model {
        m.seq
    } else {
        m.seq - 1
    };
    let title = if chat.title.ends_with("(fork)") {
        chat.title.clone()
    } else {
        format!("{} (fork)", chat.title)
    };
    let draft = if m.role == Role::User {
        let files: Vec<PublicFile> = app
            .store
            .files(&m.attachments)
            .map_err(internal)?
            .iter()
            .filter(|f| f.forgotten.is_none_or(|t| t == 0.0))
            .map(PublicFile::from)
            .collect();
        json!({"text": m.text, "files": files})
    } else {
        Value::Null
    };
    let messages = app.store.messages(&chat.id).map_err(internal)?;
    if upto < 1 || !messages.iter().any(|x| x.seq <= upto) {
        // Nothing to copy (the first message): a new, unsaved chat with the same settings.
        return Ok(Json(
            json!({"chat": null, "draft": draft, "settings": chat.settings}),
        ));
    }
    let new = app
        .store
        .chat_create(&title, &chat.settings, None, None, 0)
        .map_err(internal)?;
    app.store
        .copy_messages(&chat.id, &new.id, upto)
        .map_err(internal)?;
    app.ui.chat(&new.id);
    Ok(Json(
        json!({"chat": app.store.chat(&new.id).map_err(internal)?, "draft": draft}),
    ))
}

pub(super) async fn cancel(app: App, Path(msg_id): Path<String>) -> ApiResult<Json<Value>> {
    app.get_message(&msg_id)?;
    let m = app
        .runner
        .cancel(&msg_id)
        .await
        .ok_or_else(|| ApiError::not_found("No such message"))?;
    Ok(Json(app.ui.public_message(&m)))
}

pub(super) async fn retry(app: App, Path(msg_id): Path<String>) -> ApiResult<Json<Value>> {
    app.get_message(&msg_id)?;
    let m = app
        .runner
        .retry_now(&msg_id)
        .await
        .ok_or_else(|| ApiError::not_found("No such message"))?;
    Ok(Json(app.ui.public_message(&m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(title_of("  hello\nworld"), "hello");
        assert_eq!(title_of(&"é".repeat(61)), format!("{}…", "é".repeat(60)));
        assert_eq!(title_of(&"a".repeat(60)), "a".repeat(60));
    }
}
