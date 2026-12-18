//! Skills: the list, adding one from a `SKILL.md`, reading and deleting one.

use axum::Json;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::HeaderMap;
use jardin_core::{ApiError, ApiResult};
use serde_json::{Value, json};

use super::App;
use crate::skills::SkillError;
use crate::util::py;

pub(super) async fn list(app: App) -> Json<Value> {
    Json(json!(app.skills.list()))
}

/// Adds a skill from a SKILL.md (a name and description up top, then the instructions).
pub(super) async fn add(app: App, headers: HeaderMap, body: Bytes) -> ApiResult<Json<Value>> {
    let text = std::str::from_utf8(&body)
        .map_err(|e| ApiError::bad_request(format!("That isn't a skill file: {e}")))?;
    let filename = py::unquote(
        headers
            .get("x-filename")
            .and_then(|v| v.to_str().ok())
            .unwrap_or(""),
    );
    let s = match app.skills.add(text, &filename) {
        Ok(s) => s,
        Err(SkillError::Io(e)) => return Err(ApiError::internal(e)),
        Err(e) => {
            return Err(ApiError::bad_request(format!(
                "That isn't a skill file: {e}"
            )));
        }
    };
    app.ui
        .send(json!({"type": "skills", "skills": app.skills.list()}));
    Ok(Json(json!(s)))
}

pub(super) async fn read(app: App, Path(sid): Path<String>) -> ApiResult<Json<Value>> {
    app.skills
        .get(&sid)
        .map(|s| Json(json!(s)))
        .map_err(|_| ApiError::not_found("No such skill"))
}

/// Chats that started with it keep their copy.
pub(super) async fn remove(app: App, Path(sid): Path<String>) -> ApiResult<Json<Value>> {
    match app.skills.delete(&sid) {
        Ok(()) => {}
        Err(SkillError::Io(e)) => return Err(ApiError::internal(e)),
        Err(_) => return Err(ApiError::not_found("No such skill")),
    }
    app.ui
        .send(json!({"type": "skills", "skills": app.skills.list()}));
    Ok(Json(json!({"ok": true})))
}
