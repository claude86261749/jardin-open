//! Files: uploads, the recent-files list, forgetting, and serving a file.
//!
//! Shown in the browser (not downloaded), a file runs sandboxed in an origin of its own
//! (`Content-Security-Policy: sandbox ...`, no sniffing), so a web page or SVG an answer wrote
//! can't read this app or use your login.

use axum::Json;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use jardin_core::{ApiError, ApiResult};
use serde_json::{Value, json};

use super::{App, QueryMap, internal, query_int};
use crate::store::PublicFile;
use crate::util::py;

pub(super) const SANDBOX: &str = "sandbox allow-scripts allow-forms allow-modals allow-downloads";

fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

pub(super) async fn upload(app: App, headers: HeaderMap, body: Bytes) -> ApiResult<Json<Value>> {
    if body.is_empty() {
        return Err(ApiError::bad_request("Empty file"));
    }
    let name = py::unquote(
        &header_text(&headers, "x-filename")
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "file".into()),
    );
    let mime = header_text(&headers, "content-type")
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "application/octet-stream".into());
    let added = app
        .store
        .file_add(&name, &mime, &body, "upload")
        .map_err(internal)?;
    let f = app
        .store
        .file(&added.id)
        .map_err(internal)?
        .ok_or_else(|| ApiError::internal("the file just stored is gone"))?;
    Ok(Json(json!(PublicFile::from(&f))))
}

/// Your uploads and the files answers wrote, newest first: the list to attach from again.
pub(super) async fn recent(app: App) -> ApiResult<Json<Value>> {
    let files: Vec<PublicFile> = app
        .store
        .recent_files(200)
        .map_err(internal)?
        .iter()
        .map(PublicFile::from)
        .collect();
    Ok(Json(json!(files)))
}

/// Deletes a file from this computer. Messages that had it show it as forgotten.
pub(super) async fn forget(app: App, Path(fid): Path<String>) -> ApiResult<Json<Value>> {
    if !app.store.file_forget(&fid).map_err(internal)? {
        return Err(ApiError::not_found("No such file"));
    }
    app.ui.send(json!({"type": "files"}));
    Ok(Json(json!({"ok": true})))
}

/// The type a file is served as: text without a charset gets UTF-8, as the Python server's
/// framework added.
fn served_type(mime: &str) -> String {
    if mime.starts_with("text/") && !mime.to_ascii_lowercase().contains("charset=") {
        format!("{mime}; charset=utf-8")
    } else {
        mime.to_string()
    }
}

pub(super) async fn download(
    app: App,
    Path(fid): Path<String>,
    q: QueryMap,
) -> ApiResult<Response> {
    let download = query_int(&q, "download", 0)? != 0;
    let f = app
        .store
        .file(&fid)
        .map_err(internal)?
        .ok_or_else(|| ApiError::not_found("No such file"))?;
    if f.forgotten.is_some_and(|t| t != 0.0) || !app.store.file_exists(&fid) {
        return Err(ApiError::new(
            StatusCode::GONE,
            format!("{} was forgotten: it's no longer on this computer", f.name),
        ));
    }
    let data = app.store.file_bytes(&fid).map_err(internal)?;
    let mut resp = data.into_response();
    let h = resp.headers_mut();
    h.remove(header::CONTENT_TYPE);
    if !f.mime.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&served_type(&f.mime)) {
            h.insert(header::CONTENT_TYPE, v);
        }
    }
    let disposition = format!(
        "{}; filename*=UTF-8''{}",
        if download { "attachment" } else { "inline" },
        py::quote(&f.name)
    );
    if let Ok(v) = HeaderValue::from_str(&disposition) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if !download {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(SANDBOX),
        );
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
    }
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types() {
        assert_eq!(served_type("text/plain"), "text/plain; charset=utf-8");
        assert_eq!(
            served_type("text/plain; charset=utf-8"),
            "text/plain; charset=utf-8"
        );
        assert_eq!(served_type("image/png"), "image/png");
    }
}
