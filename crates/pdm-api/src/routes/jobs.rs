//! Jobs, agent jobs and approvals routes.

use super::common::*;
use super::mfg::owned_item;

#[derive(Deserialize)]
pub struct ApprovalListQuery {
    pub status: Option<String>,
    pub mine: Option<bool>,
    pub page: Option<u32>,
    pub limit: Option<u32>,
}

#[derive(Deserialize)]
pub struct LifecycleTransitionReq {
    pub state: String,
}

#[derive(Deserialize)]
pub struct ApprovalDecideReq {
    pub decision: String,
    pub note: Option<String>,
}

#[derive(Deserialize)]
pub struct ApprovalCreateReq {
    pub item_id: Uuid,
    pub assignee_ids: Option<Vec<Uuid>>,
    pub note: Option<String>,
}

pub async fn get_job_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let job = pdm_db::get_job(&state.pool, id, authed.org_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("job".into())))?;
    Ok(Json(serde_json::json!({"job":job})))
}

/// POST /jobs/{id}/cancel — end a queued or running task. A queued task settles
/// to `cancelled` at once; a running task gets `cancel_requested`, and the
/// worker kills its process and settles it. Already-finished tasks answer 409.
pub async fn cancel_job_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let Some(job) = pdm_db::cancel_job(&state.pool, id, org).await? else {
        let status = pdm_db::get_job(&state.pool, id, org)
            .await?
            .map(|j| j.status)
            .ok_or_else(|| AppError(PdmError::NotFound("job".into())))?;
        return Err(AppError(PdmError::Conflict(format!(
            "the task is {status} — only queued or running tasks can be ended"
        ))));
    };
    // A nest that never started settles with its job; a running one is settled
    // by the worker when it kills the solve.
    if job.kind == "laser.nest"
        && job.status == "cancelled"
        && let Some(nest_id) = job
            .payload
            .get("nest_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
    {
        let _ = pdm_db::set_laser_nest_status(&state.pool, org, nest_id, "cancelled", None).await;
    }
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "job.cancel_requested",
        "job",
        Some(id),
        Some(serde_json::json!({ "kind": job.kind, "status": job.status })),
    )
    .await?;
    Ok(Json(serde_json::json!({"job":job})))
}

/// The most a job payload or result may weigh, once serialized.
pub(crate) const AGENT_JOB_JSON_MAX_BYTES: usize = 65_536;

/// Check a job kind for an agent job: 1 to 64 characters, starts with a lowercase letter or
/// digit, uses only lowercase letters, digits, `.`, `-` and `_`, and has at least one `.`.
pub(crate) fn check_agent_kind(kind: &str) -> Result<(), PdmError> {
    let valid = (1..=64).contains(&kind.len())
        && kind.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && kind.contains('.');
    if valid {
        Ok(())
    } else {
        Err(PdmError::BadRequest(
            "kind must be 1 to 64 characters, start with a lowercase letter or digit, use only a-z, 0-9, '.', '-' and '_', and contain a '.'".into(),
        ))
    }
}

/// Check an agent pool name: 1 to 64 characters, starts with a lowercase letter or digit, and
/// uses only lowercase letters, digits, `.`, `-` and `_`.
pub(crate) fn check_agent_pool(pool: &str) -> Result<(), PdmError> {
    let valid = (1..=64).contains(&pool.len())
        && pool.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && pool
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'));
    if valid {
        Ok(())
    } else {
        Err(PdmError::BadRequest(
            "pool must be 1 to 64 characters, start with a lowercase letter or digit, and use only a-z, 0-9, '.', '-' and '_'".into(),
        ))
    }
}

/// Check the list of kinds an agent asks to claim: 1 to 20 valid kinds.
pub(crate) fn check_agent_kinds(kinds: &[String]) -> Result<(), PdmError> {
    if !(1..=20).contains(&kinds.len()) {
        return Err(PdmError::BadRequest("kinds must list 1 to 20 kinds".into()));
    }
    kinds.iter().try_for_each(|k| check_agent_kind(k))
}

/// Check that a payload or result is a JSON object of at most 65536 bytes.
pub(crate) fn check_agent_json_object(
    field: &str,
    value: &serde_json::Value,
) -> Result<(), PdmError> {
    if !value.is_object() {
        return Err(PdmError::BadRequest(format!(
            "{field} must be a JSON object"
        )));
    }
    let size = serde_json::to_vec(value)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    if size > AGENT_JOB_JSON_MAX_BYTES {
        return Err(PdmError::BadRequest(format!(
            "{field} must be at most {AGENT_JOB_JSON_MAX_BYTES} bytes"
        )));
    }
    Ok(())
}

/// The lease a claim or progress report asks for: 10 to 3600 seconds, 300 by default.
pub(crate) fn check_agent_lease(seconds: Option<i64>) -> Result<i64, PdmError> {
    match seconds {
        None => Ok(300),
        Some(n) if (10..=3600).contains(&n) => Ok(n),
        Some(_) => Err(PdmError::BadRequest(
            "lease_seconds must be from 10 to 3600".into(),
        )),
    }
}

/// The progress a runner reports: 0 to 100.
pub(crate) fn check_agent_progress(progress: Option<i64>) -> Result<Option<i16>, PdmError> {
    match progress {
        None => Ok(None),
        Some(p) if (0..=100).contains(&p) => Ok(Some(p as i16)),
        Some(_) => Err(PdmError::BadRequest(
            "progress must be from 0 to 100".into(),
        )),
    }
}

/// The answer when a progress or finish report changes no row: 404 for a job the org does not
/// have, else 409 with the job's status.
async fn agent_job_not_held(state: &AppState, id: Uuid, org: Uuid) -> AppError {
    match pdm_db::get_job(&state.pool, id, org).await {
        Ok(None) => AppError(PdmError::NotFound("job".into())),
        Ok(Some(job)) => AppError(PdmError::Conflict(format!(
            "the job is {}, or another runner holds it",
            job.status
        ))),
        Err(e) => AppError(e),
    }
}

#[derive(Deserialize)]
pub struct CreateAgentJobReq {
    pub kind: String,
    pub pool: String,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
    #[serde(default)]
    pub max_attempts: Option<i32>,
}

#[derive(Deserialize)]
pub struct ClaimAgentJobReq {
    pub pool: String,
    pub kinds: Vec<String>,
    #[serde(default)]
    pub lease_seconds: Option<i64>,
}

#[derive(Deserialize)]
pub struct AgentJobProgressReq {
    #[serde(default)]
    pub progress: Option<i64>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub lease_seconds: Option<i64>,
}

#[derive(Deserialize)]
pub struct FinishAgentJobReq {
    pub ok: bool,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    #[serde(default)]
    pub error: Option<String>,
}

/// POST /jobs: queue a job for a desktop agent in a pool. The server worker never runs it.
pub async fn create_agent_job_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateAgentJobReq>,
) -> Result<(StatusCode, Json<serde_json::Value>), AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    check_agent_kind(&body.kind)?;
    check_agent_pool(&body.pool)?;
    let payload = body.payload.unwrap_or_else(|| serde_json::json!({}));
    check_agent_json_object("payload", &payload)?;
    let max_attempts = match body.max_attempts {
        None => 3,
        Some(n) if (1..=10).contains(&n) => n,
        Some(_) => {
            return Err(AppError(PdmError::BadRequest(
                "max_attempts must be from 1 to 10".into(),
            )));
        }
    };
    let job = pdm_db::enqueue_agent_job(
        &state.pool,
        org,
        &body.kind,
        &body.pool,
        &payload,
        user.id,
        max_attempts,
    )
    .await?;
    pdm_db::record_agent_job_event(
        &state.pool,
        &job,
        Some(user.id),
        "job.queued",
        serde_json::json!({}),
    )
    .await;
    Ok((StatusCode::CREATED, Json(serde_json::json!({"job": job}))))
}

/// POST /jobs/claim: an agent asks for the oldest queued job of its pool that it can run. Expired
/// leases are settled first. Answers `{"job": null}` when nothing matches.
pub async fn claim_agent_job_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<ClaimAgentJobReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    check_agent_pool(&body.pool)?;
    check_agent_kinds(&body.kinds)?;
    let lease = check_agent_lease(body.lease_seconds)?;
    let settled = pdm_db::settle_expired_agent_leases(&state.pool, Some(org)).await?;
    for job in &settled {
        pdm_db::record_settle_event(&state.pool, job, Some(user.id), "lease_expired").await;
    }
    let job =
        pdm_db::claim_agent_job(&state.pool, org, user.id, &body.pool, &body.kinds, lease).await?;
    if let Some(job) = &job {
        pdm_db::record_agent_job_event(
            &state.pool,
            job,
            Some(user.id),
            "job.started",
            serde_json::json!({}),
        )
        .await;
    }
    Ok(Json(serde_json::json!({"job": job})))
}

/// POST /runners/report: a CAM runner reports its pool and its sheet
/// template's tools (name and diameter). Refreshes its last-seen time.
pub async fn report_cam_runner(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    let _user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let pool = body
        .get("pool")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    check_agent_pool(pool)?;
    let runner_id = body
        .get("runner_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if runner_id.is_empty() || runner_id.len() > 128 {
        return Err(AppError(PdmError::Validation(
            "runner_id must be a non-empty identifier".into(),
        )));
    }
    let tools = body.get("tools").filter(|t| !t.is_null());
    let named = |t: &serde_json::Value| {
        t["name"].as_str().is_some_and(|n| !n.is_empty())
            && t["diameter"]
                .as_f64()
                .is_some_and(|d| d.is_finite() && d > 0.0)
    };
    if tools.is_some_and(|t| !t.as_array().is_some_and(|ts| ts.iter().all(named))) {
        return Err(AppError(PdmError::Validation(
            "tools must be a list of {name, diameter} with a diameter above 0".into(),
        )));
    }
    pdm_db::upsert_cam_runner_report(&state.pool, org, pool, runner_id, tools).await?;
    Ok(serde_json::json!({ "ok": true }).into())
}

/// How long a CAM runner counts as online after its last report. A runner reports each minute
/// while it waits, and not while it runs a job.
const CAM_RUNNER_ONLINE_SECONDS: i64 = 600;

/// GET /runners: the CAM pools reported for this org: whether a runner reported recently, and the
/// tools of its online runners. A pool with none online keeps the tools of its last report.
pub async fn list_cam_runners(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let _user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let reports = pdm_db::list_cam_runner_reports(&state.pool, org).await?;
    Ok(serde_json::json!({ "runners": cam_pools(&reports, chrono::Utc::now()) }).into())
}

/// The pools of these runner reports, by name. `reports` comes newest first, so when two runners
/// name one tool, the newest diameter stands.
pub(crate) fn cam_pools(
    reports: &[pdm_db::CamRunnerReport],
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<serde_json::Value> {
    let mut by_pool: std::collections::BTreeMap<&str, Vec<&pdm_db::CamRunnerReport>> =
        std::collections::BTreeMap::new();
    for r in reports {
        by_pool.entry(&r.pool).or_default().push(r);
    }
    by_pool
        .into_iter()
        .map(|(pool, reports)| {
            let online = |r: &pdm_db::CamRunnerReport| {
                now.signed_duration_since(r.last_seen).num_seconds() < CAM_RUNNER_ONLINE_SECONDS
            };
            let any_online = reports.iter().any(|r| online(r));
            let mut tools: Vec<&serde_json::Value> = Vec::new();
            for r in &reports {
                if any_online && !online(r) || !any_online && !tools.is_empty() {
                    break;
                }
                for t in r
                    .tools
                    .as_ref()
                    .and_then(|t| t.as_array())
                    .into_iter()
                    .flatten()
                {
                    if !tools.iter().any(|known| known["name"] == t["name"]) {
                        tools.push(t);
                    }
                }
            }
            serde_json::json!({
                "pool": pool,
                "tools": tools,
                "online": any_online,
                "last_seen": reports.first().map(|r| r.last_seen.to_rfc3339()),
            })
        })
        .collect()
}

/// POST /jobs/{id}/progress: an agent reports how far its job is and renews the lease. The answer
/// says whether an end was asked for, so the agent can stop its work.
pub async fn agent_job_progress_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<AgentJobProgressReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let progress = check_agent_progress(body.progress)?;
    let lease = check_agent_lease(body.lease_seconds)?;
    let Some(job) = pdm_db::agent_job_progress(
        &state.pool,
        org,
        id,
        user.id,
        progress,
        body.note.as_deref(),
        lease,
    )
    .await?
    else {
        return Err(agent_job_not_held(&state, id, org).await);
    };
    let cancel_requested = job.cancel_requested;
    Ok(Json(
        serde_json::json!({"job": job, "cancel_requested": cancel_requested}),
    ))
}

/// POST /jobs/{id}/finish: an agent reports the end of its job, with a result or an error. A job
/// that was ended while it ran settles to `cancelled`.
pub async fn finish_agent_job_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<FinishAgentJobReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    if let Some(result) = &body.result {
        check_agent_json_object("result", result)?;
    }
    let error = body.error.unwrap_or_default();
    let Some(job) = pdm_db::finish_agent_job(
        &state.pool,
        org,
        id,
        user.id,
        body.ok,
        body.result.as_ref(),
        &error,
    )
    .await?
    else {
        return Err(agent_job_not_held(&state, id, org).await);
    };
    match job.status.as_str() {
        "done" => {
            pdm_db::record_agent_job_event(
                &state.pool,
                &job,
                Some(user.id),
                "job.finished",
                serde_json::json!({}),
            )
            .await
        }
        "cancelled" => {
            pdm_db::record_agent_job_event(
                &state.pool,
                &job,
                Some(user.id),
                "job.cancelled",
                serde_json::json!({}),
            )
            .await
        }
        _ => pdm_db::record_settle_event(&state.pool, &job, Some(user.id), "lease_expired").await,
    }
    Ok(Json(serde_json::json!({"job": job})))
}

/// GET /jobs?limit=... — recent background jobs. `active=1` is the running work
/// plus the queue, for the task menu.
pub async fn list_jobs_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<JobsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let limit = q.limit.unwrap_or(20).min(100) as i32;
    let jobs = if let Some(nest_id) = q.router_nest {
        require_role(&authed, "editor")?;
        pdm_db::list_nest_router_jobs(&state.pool, org, nest_id).await?
    } else if matches!(
        q.active.as_deref().map(str::trim),
        Some("1" | "true" | "yes" | "on")
    ) {
        pdm_db::list_active_jobs(&state.pool, org, limit).await?
    } else {
        pdm_db::list_jobs(&state.pool, org, limit).await?
    };
    Ok(serde_json::json!({ "jobs": jobs }).into())
}

#[derive(Deserialize)]
pub struct JobsQuery {
    pub router_nest: Option<Uuid>,
    pub limit: Option<u32>,
    /// `1` or `true`: only queued and running jobs, queue order.
    pub active: Option<String>,
}

/// GET /approvals?status=pending&mine=true — the approval inbox, paginated.
pub async fn list_approvals_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<ApprovalListQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user_id = if q.mine.unwrap_or(false) {
        Some(require_user(&authed)?.id)
    } else {
        None
    };
    let (page, limit) = pdm_db::pagination(q.page, q.limit);
    let p =
        pdm_db::list_approval_requests(&state.pool, org, q.status.as_deref(), user_id, page, limit)
            .await?;
    Ok(serde_json::json!({
        "approvals": p.items,
        "page": p.page,
        "limit": p.limit,
        "total": p.total,
        "has_more": p.has_more,
    })
    .into())
}

/// POST /approvals — create an approval request for an item, routed to
/// assignees (default: the org's editors/admins when none are named). Every
/// named assignee must be an active user of the org (400 otherwise).
pub async fn create_approval_request_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<ApprovalCreateReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let item = pdm_db::get_item(&state.pool, body.item_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("item {}", body.item_id))))?;
    let assignees = body.assignee_ids.unwrap_or_default();
    let request = pdm_db::create_approval_request(
        &state.pool,
        org,
        body.item_id,
        Some(user.id),
        &assignees,
        None,
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "approval.requested",
        "approval_request",
        Some(request.id),
        Some(serde_json::json!({
            "item_id": body.item_id,
            "part_number": item.part_number,
            "assignees": assignees,
            "note": body.note,
        })),
    )
    .await?;
    pdm_db::enqueue_outbox(
        &state.pool,
        org,
        "approval.requested",
        &serde_json::json!({
            "request_id": request.id,
            "item_id": body.item_id,
            "requested_by": user.id,
            "assignees": assignees,
        }),
    )
    .await?;
    Ok(serde_json::json!({ "approval_request": request }).into())
}

/// POST /approvals/{id}/decide — approve or reject a pending request (with
/// optional note). On approve: release the item (WIP -> Released) as a new
/// revision, with the version, label and note the release asked for. The
/// decision and the release are one step: if the release fails, the request
/// stays pending. Emits audit + outbox events.
pub async fn decide_approval_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(request_id): Path<Uuid>,
    Json(body): Json<ApprovalDecideReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let is_lead = matches!(user.role.as_str(), "admin" | "editor");

    let note = body.note.clone();
    let decision = body.decision.trim();
    if decision != "approve" && decision != "reject" {
        return Err(AppError(PdmError::Validation(
            "decision must be 'approve' or 'reject'".into(),
        )));
    }

    // One transaction: the decision, then the release (approve) or the move back to WIP (reject).
    let outcome = pdm_db::decide_approval_request(
        &state.pool,
        org,
        request_id,
        user.id,
        is_lead,
        decision,
        note.as_deref().unwrap_or(""),
    )
    .await?;
    let request = outcome.request;

    let mut revision: Option<serde_json::Value> = None;
    let mut item: Option<serde_json::Value> = None;
    if let Some(item_id) = request.item_id {
        let owned = owned_item(&state, org, item_id).await?;
        item = Some(serde_json::json!(owned));
        if let Some((rev, version_seq)) = outcome.released {
            revision = Some(serde_json::json!(rev));
            pdm_db::record_audit(
                &state.pool,
                org,
                Some(user.id),
                "",
                "item.release",
                "item",
                Some(item_id),
                Some(serde_json::json!({
                    "revision": rev.label,
                    "version_seq": version_seq,
                    "approval_request": request_id,
                    "kind": rev.kind,
                })),
            )
            .await?;
            pdm_db::enqueue_outbox(
                &state.pool,
                org,
                "item.released",
                &serde_json::json!({
                    "item_id": item_id,
                    "revision": rev.label,
                    "version_seq": version_seq,
                    "user_id": user.id,
                    "approval_request": request_id,
                    "revision_id": rev.id,
                    "kind": rev.kind,
                }),
            )
            .await?;
        }
    }

    let decision_action = format!("approval.{decision}");
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        &decision_action,
        "approval_request",
        Some(request_id),
        Some(serde_json::json!({
            "item_id": request.item_id,
            "decision": decision,
            "note": note,
        })),
    )
    .await?;
    pdm_db::enqueue_outbox(
        &state.pool,
        org,
        "approval.decided",
        &serde_json::json!({
            "request_id": request_id,
            "item_id": request.item_id,
            "decision": decision,
            "user_id": user.id,
        }),
    )
    .await?;

    Ok(serde_json::json!({
        "request": request,
        "decision": decision,
        "item": item,
        "revision": revision,
    })
    .into())
}

/// PATCH /items/{item_id}/lifecycle — flip lifecycle state after validating
/// the transition against the org's lifecycle definition. Editor+ only.
pub async fn transition_lifecycle_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<LifecycleTransitionReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let _lead = require_role(&authed, "editor")?;
    let user = require_user(&authed)?.clone();

    let target = body.state.trim();
    if target.is_empty() {
        return Err(AppError(PdmError::Validation("state is required".into())));
    }

    let item = pdm_db::get_item(&state.pool, item_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("item {item_id}"))))?;
    let from = item.lifecycle_state.as_str();
    if from == target {
        return Err(AppError(PdmError::Conflict(format!(
            "item is already in state '{target}'"
        ))));
    }

    let definitions = pdm_db::list_lifecycle_definitions(&state.pool, org).await?;
    if definitions.is_empty() {
        return Err(AppError(PdmError::BadRequest(
            "org has no lifecycle definition configured".into(),
        )));
    }

    if !pdm_db::lifecycle_transition_exists(&state.pool, org, from, target).await? {
        return Err(AppError(PdmError::BadRequest(format!(
            "lifecycle transition '{from}' -> '{target}' is not permitted by the definition"
        ))));
    }

    let item = pdm_db::set_item_lifecycle_state(&state.pool, org, item_id, target).await?;

    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.lifecycle_transitioned",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "from": from, "to": target })),
    )
    .await?;
    pdm_db::enqueue_outbox(
        &state.pool,
        org,
        "item.lifecycle_transitioned",
        &serde_json::json!({
            "item_id": item_id,
            "from": from,
            "to": target,
            "user_id": user.id,
        }),
    )
    .await?;

    Ok(serde_json::json!({ "item": item }).into())
}
