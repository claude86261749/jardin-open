//! `/api/google*`: the sign-ins and which service uses which. Like every `/api` route, only for a
//! signed-in browser (or a script with the server's key); no sandbox can reach them.
//!
//! ```text
//! GET    /api/google                          the sign-ins (never their secrets), and the services
//! POST   /api/google/credentials              {label?, token, client_id?, client_secret?}: connect one
//! PATCH  /api/google/credentials/{id}         {label?, token?, client_id?, client_secret?}
//! DELETE /api/google/credentials/{id}         forget it here (it isn't revoked at Google)
//! POST   /api/google/credentials/{id}/check   ask Google again now
//! POST   /api/google/credentials/{id}/token   an access token, for you
//! PUT    /api/google/use                      {drive?, colab?, pi_drive?, pi_colab?}
//! ```

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use jardin_core::{ApiError, ApiResult};
use serde_json::{Value, json};

use crate::google::{Google, SigninInput};

type S = State<Arc<Google>>;
type J = ApiResult<axum::Json<Value>>;

/// A JSON body; a malformed one is a 422 with a `detail`. Never echoes the body (it may hold a
/// token).
pub struct Body<T>(pub T);

impl<T: serde::de::DeserializeOwned, St: Send + Sync> axum::extract::FromRequest<St> for Body<T> {
    type Rejection = ApiError;
    async fn from_request(req: axum::extract::Request, state: &St) -> Result<Self, ApiError> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(v)) => Ok(Body(v)),
            Err(_) => Err(ApiError::unprocessable(
                "Expected a JSON object with the sign-in's fields",
            )),
        }
    }
}

/// Answers with secrets in them are never kept by the browser or anything in between.
fn no_store(v: Value) -> Response {
    let mut r = axum::Json(v).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn id_ok(id: &str) -> ApiResult<()> {
    if id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(ApiError::not_found("No such Google sign-in"))
    }
}

pub fn routes(google: Arc<Google>) -> Router {
    Router::new()
        .route("/api/google", get(overview))
        .route("/api/google/credentials", post(add))
        .route(
            "/api/google/credentials/{id}",
            axum::routing::patch(update).delete(remove),
        )
        .route("/api/google/credentials/{id}/check", post(check))
        .route("/api/google/credentials/{id}/token", post(token))
        .route("/api/google/use", put(set_use))
        // A sign-in is a few KB; nothing here takes more.
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .with_state(google)
}

async fn overview(State(g): S) -> J {
    Ok(axum::Json(g.overview()?))
}

async fn add(State(g): S, Body(b): Body<SigninInput>) -> ApiResult<Response> {
    Ok(no_store(g.add(b).await?))
}

async fn update(
    State(g): S,
    Path(id): Path<String>,
    Body(b): Body<SigninInput>,
) -> ApiResult<Response> {
    id_ok(&id)?;
    Ok(no_store(g.update(&id, b).await?))
}

async fn remove(State(g): S, Path(id): Path<String>) -> J {
    id_ok(&id)?;
    g.remove(&id).await?;
    Ok(axum::Json(json!({"ok": true})))
}

async fn check(State(g): S, Path(id): Path<String>) -> J {
    id_ok(&id)?;
    Ok(axum::Json(g.check(&id).await?))
}

async fn token(State(g): S, Path(id): Path<String>) -> ApiResult<Response> {
    id_ok(&id)?;
    Ok(no_store(g.access_token(&id).await?.to_json()))
}

async fn set_use(State(g): S, Body(b): Body<Value>) -> J {
    if !b.is_object() {
        return Err(ApiError::unprocessable("Expected a JSON object"));
    }
    Ok(axum::Json(g.set_use(&b)?))
}
