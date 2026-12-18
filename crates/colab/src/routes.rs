//! `/api/colab*`, as the Python server answered it.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use jardin_core::{ApiError, ApiResult};

use crate::colab::Colab;
use crate::model::ColabState;

pub fn routes(colab: Arc<Colab>) -> Router {
    Router::new()
        .route("/api/colab", get(state))
        .route("/api/colab/refresh", post(refresh))
        .route("/api/colab/runtimes/{endpoint}/stop", post(stop_runtime))
        .with_state(colab)
}

async fn state(State(colab): State<Arc<Colab>>) -> Json<ColabState> {
    Json(colab.state())
}

async fn refresh(State(colab): State<Arc<Colab>>) -> Json<ColabState> {
    Json(colab.check().await)
}

async fn stop_runtime(
    State(colab): State<Arc<Colab>>,
    Path(endpoint): Path<String>,
) -> ApiResult<Json<ColabState>> {
    colab
        .stop_runtime(&endpoint)
        .await
        .map(Json)
        .map_err(|e| ApiError::bad_request(e.message))
}
