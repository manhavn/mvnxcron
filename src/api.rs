use crate::{
    daemon::App,
    model::{now_ms, Job, Manifest},
    scheduler,
};
use anyhow::anyhow;
use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::SocketAddr;
use subtle::ConstantTimeEq;

#[derive(Debug)]
struct ApiError(StatusCode, String);
impl ApiError {
    fn bad(msg: impl ToString) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.to_string())
    }
    fn not_found() -> Self {
        Self(StatusCode::NOT_FOUND, "Not found".into())
    }
    fn internal(e: impl std::fmt::Display) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
type ApiResult<T> = std::result::Result<T, ApiError>;

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/assets/app.js", get(js))
        .route("/assets/app.css", get(css))
        .route("/api/status", get(status))
        .route("/api/jobs", get(list_jobs).post(create_job))
        .route(
            "/api/jobs/{id}",
            axum::routing::put(edit_job).delete(delete_job),
        )
        .route("/api/jobs/{id}/toggle", post(toggle_job))
        .route("/api/jobs/{id}/run", post(run_job))
        .route("/api/runs", get(list_runs).delete(clear_runs))
        .route("/api/runs/{id}", axum::routing::delete(delete_run))
        .route("/api/backup", get(backup))
        .route("/api/restore", post(restore))
        .route("/api/sync", post(sync_now))
        .route("/api/logout", post(logout))
        .route("/api/control/status", get(control_status))
        .route("/api/control/token", post(control_token))
        .route("/api/control/logout", post(control_logout))
        .route("/api/control/sync", post(control_sync))
        .route("/api/control/backup", get(control_backup))
        .route("/api/control/restore", post(control_restore))
        .with_state(app)
        .layer(tower_http::limit::RequestBodyLimitLayer::new(
            2 * 1024 * 1024,
        ))
}

fn security_headers(content_type: &'static str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("content-security-policy", HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"));
    h
}
async fn home() -> impl IntoResponse {
    (
        security_headers("text/html; charset=utf-8"),
        include_str!("../web/index.html"),
    )
}
async fn css() -> impl IntoResponse {
    (
        security_headers("text/css; charset=utf-8"),
        include_str!("../web/app.css"),
    )
}
async fn js() -> impl IntoResponse {
    (
        security_headers("text/javascript; charset=utf-8"),
        include_str!("../web/app.js"),
    )
}

async fn admin(headers: &HeaderMap, app: &App) -> ApiResult<()> {
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "Admin token required".into()))?;
    let expected = app.token.read().await;
    let valid = expected
        .as_deref()
        .map(|e| safe_eq(supplied, e))
        .unwrap_or(false);
    if valid {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "Invalid or expired token".into(),
        ))
    }
}
fn safe_eq(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}
fn control(headers: &HeaderMap, peer: SocketAddr, app: &App) -> ApiResult<()> {
    if !peer.ip().is_loopback() {
        return Err(ApiError(StatusCode::FORBIDDEN, "Local control only".into()));
    }
    let supplied = headers
        .get("x-mvnx-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if safe_eq(supplied, &app.control_secret) {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "Invalid local control credential".into(),
        ))
    }
}

#[derive(Serialize)]
struct StatusPayload {
    service: &'static str,
    now_ms: i64,
    jobs: usize,
    enabled: usize,
    remote_configured: bool,
    local_revision: i64,
    remote_updated_at_ms: i64,
    sync: crate::daemon::SyncState,
    running_jobs: usize,
}
async fn build_status(app: &App) -> ApiResult<StatusPayload> {
    let jobs = app.store.jobs().map_err(ApiError::internal)?;
    let snapshot = app.store.snapshot().map_err(ApiError::internal)?;
    Ok(StatusPayload {
        service: "mvnxcron",
        now_ms: now_ms(),
        jobs: jobs.len(),
        enabled: jobs.iter().filter(|j| j.enabled).count(),
        remote_configured: app
            .paths
            .remote_config()
            .map_err(ApiError::internal)?
            .is_some(),
        local_revision: snapshot.revision,
        remote_updated_at_ms: snapshot.updated_at_ms,
        sync: app.sync_state.read().await.clone(),
        running_jobs: app.inflight.lock().await.len(),
    })
}
async fn status(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<StatusPayload>> {
    admin(&headers, &app).await?;
    Ok(Json(build_status(&app).await?))
}
async fn control_status(
    State(app): State<App>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<StatusPayload>> {
    control(&headers, peer, &app)?;
    Ok(Json(build_status(&app).await?))
}
async fn control_token(
    State(app): State<App>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    control(&headers, peer, &app)?;
    let token = app.rotate_token().await;
    Ok(Json(
        json!({"token":token, "note":"This token replaces and revokes the previous token. It is not persisted."}),
    ))
}
async fn control_logout(
    State(app): State<App>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    control(&headers, peer, &app)?;
    app.revoke_token().await;
    Ok(Json(json!({"ok":true})))
}
async fn logout(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    app.revoke_token().await;
    Ok(Json(json!({"ok":true})))
}
async fn list_jobs(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Vec<Job>>> {
    admin(&headers, &app).await?;
    Ok(Json(app.store.jobs().map_err(ApiError::internal)?))
}
async fn create_job(
    State(app): State<App>,
    headers: HeaderMap,
    Json(payload): Json<Job>,
) -> ApiResult<Json<Job>> {
    admin(&headers, &app).await?;
    let job = payload.prepared(None).map_err(ApiError::bad)?;
    let job_copy = job.clone();
    app.update_manifest(move |m| {
        m.jobs.push(job_copy);
        Ok(())
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(Json(job))
}
async fn edit_job(
    Path(id): Path<String>,
    State(app): State<App>,
    headers: HeaderMap,
    Json(payload): Json<Job>,
) -> ApiResult<Json<Job>> {
    admin(&headers, &app).await?;
    let mut updated: Option<Job> = None;
    app.update_manifest(|m| {
        let original = m
            .jobs
            .iter()
            .position(|j| j.id == id)
            .ok_or_else(|| anyhow!("Job not found"))?;
        let job = payload.clone().prepared(Some(&m.jobs[original]))?;
        m.jobs[original] = job.clone();
        updated = Some(job);
        Ok(())
    })
    .await
    .map_err(ApiError::bad)?;
    Ok(Json(updated.ok_or_else(ApiError::not_found)?))
}
async fn delete_job(
    Path(id): Path<String>,
    State(app): State<App>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    app.update_manifest(|m| {
        let initial = m.jobs.len();
        m.jobs.retain(|j| j.id != id);
        if initial == m.jobs.len() {
            return Err(anyhow!("Job not found"));
        }
        Ok(())
    })
    .await
    .map_err(ApiError::bad)?;
    Ok(Json(json!({"ok":true})))
}
#[derive(Deserialize)]
struct Toggle {
    enabled: bool,
}
async fn toggle_job(
    Path(id): Path<String>,
    State(app): State<App>,
    headers: HeaderMap,
    Json(t): Json<Toggle>,
) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    app.update_manifest(|m| {
        let j = m
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or_else(|| anyhow!("Job not found"))?;
        j.enabled = t.enabled;
        j.updated_at_ms = now_ms();
        Ok(())
    })
    .await
    .map_err(ApiError::bad)?;
    Ok(Json(json!({"ok":true})))
}
async fn run_job(
    Path(id): Path<String>,
    State(app): State<App>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    let job = app
        .store
        .job(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    let run_id = scheduler::dispatch(app, job, now_ms(), "manual")
        .await
        .map_err(ApiError::internal)?;
    match run_id {
        Some(id) => Ok(Json(json!({"run_id":id}))),
        None => Err(ApiError(
            StatusCode::CONFLICT,
            "Job already running or concurrency limit reached".into(),
        )),
    }
}
#[derive(Deserialize)]
struct RunQuery {
    limit: Option<usize>,
    job: Option<String>,
}
async fn list_runs(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<RunQuery>,
) -> ApiResult<Json<Vec<crate::model::RunRecord>>> {
    admin(&headers, &app).await?;
    Ok(Json(
        app.store
            .runs(q.limit.unwrap_or(100), q.job.as_deref())
            .map_err(ApiError::internal)?,
    ))
}
async fn clear_runs(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<RunQuery>,
) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    let deleted = app
        .store
        .clear_runs(q.job.as_deref())
        .map_err(ApiError::internal)?;
    Ok(Json(json!({"ok": true, "deleted": deleted})))
}
async fn delete_run(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    let deleted = app.store.delete_run(&id).map_err(ApiError::internal)?;
    if !deleted {
        return Err(ApiError::bad("Execution record not found or still running"));
    }
    Ok(Json(json!({"ok": true})))
}
async fn backup(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Manifest>> {
    admin(&headers, &app).await?;
    Ok(Json(app.store.snapshot().map_err(ApiError::internal)?))
}
async fn control_backup(
    State(app): State<App>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Manifest>> {
    control(&headers, peer, &app)?;
    Ok(Json(app.store.snapshot().map_err(ApiError::internal)?))
}
async fn apply_restore(app: &App, incoming: Manifest) -> ApiResult<Json<Value>> {
    incoming.validate().map_err(ApiError::bad)?;
    let count = incoming.jobs.len();
    app.update_manifest(move |m| {
        m.jobs = incoming.jobs;
        Ok(())
    })
    .await
    .map_err(ApiError::internal)?;
    Ok(Json(json!({"ok":true,"jobs":count})))
}
async fn restore(
    State(app): State<App>,
    headers: HeaderMap,
    Json(incoming): Json<Manifest>,
) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    apply_restore(&app, incoming).await
}
async fn control_restore(
    State(app): State<App>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(incoming): Json<Manifest>,
) -> ApiResult<Json<Value>> {
    control(&headers, peer, &app)?;
    apply_restore(&app, incoming).await
}
#[derive(Deserialize)]
struct SyncQuery {
    force: Option<bool>,
}
async fn do_sync(app: &App, force: bool) -> ApiResult<Json<Value>> {
    let changed = app.sync_once(force).await.map_err(ApiError::internal)?;
    Ok(Json(json!({"ok":true,"changed":changed})))
}
async fn sync_now(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    admin(&headers, &app).await?;
    do_sync(&app, true).await
}
async fn control_sync(
    State(app): State<App>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(q): Query<SyncQuery>,
) -> ApiResult<Json<Value>> {
    control(&headers, peer, &app)?;
    do_sync(&app, q.force.unwrap_or(true)).await
}
