//! Check-in/out, blobs and versions routes.

use super::catalog::require_item_in_org;
use super::catalog::require_project_and_folder;
use super::common::*;
use super::mfg::owned_item;
use super::mfg::sees_unreleased;
use super::settings::release_kind;

#[derive(Deserialize)]
pub struct CheckoutReq {
    /// The workstation that takes the lease. A missing one is the empty string.
    pub workstation: Option<String>,
    /// An optional session id. Two sessions of one user on one workstation are two holders.
    pub session: Option<String>,
}

/// DELETE /items/{item_id}/checkout?workstation=..&session=..&force=true&reason=..
#[derive(Deserialize)]
pub struct UndoCheckoutQuery {
    pub workstation: Option<String>,
    pub session: Option<String>,
    /// Release a lease held on another workstation or session: the same user's lease from any
    /// workstation, or anyone's lease for an admin.
    #[serde(default)]
    pub force: Option<bool>,
    /// Why the lease is being released. Required when an admin releases another user's lease, so
    /// the audit log records the reason.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Deserialize)]
pub struct CheckinReq {
    pub sha256: String,
    pub commit_message: Option<String>,
    pub base_version: Option<i32>,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    /// Check in as a new *major* version (V2 - R1 instead of V1 - R2+).
    /// Default `false`: the save is a new revision of the current version.
    #[serde(default)]
    pub new_version: Option<bool>,
    /// The workstation that holds the lease. A request that names one must come from the holder.
    /// A request with none checks the user only, as older clients expect.
    #[serde(default)]
    pub workstation: Option<String>,
    /// The session id of the holder (see `CheckoutReq`).
    #[serde(default)]
    pub session: Option<String>,
    /// Keep the lease after the check-in, renewed, with the new version as its base.
    #[serde(default)]
    pub keep_lease: Option<bool>,
    /// The versions this version uses. Each one must be an existing version of the organization.
    #[serde(default)]
    pub references: Option<Vec<ReferenceReq>>,
    /// The files this version uses that the PDM does not hold. Their names are not checked against
    /// the PDM.
    #[serde(default)]
    pub unresolved_references: Option<Vec<UnresolvedReferenceReq>>,
    /// The design of this version has bodies of its own, besides the versions it links. Unset
    /// when the client does not say.
    #[serde(default)]
    pub own_bodies: Option<bool>,
}

/// One file that a check-in uses but the PDM does not hold (`unresolved_references`).
#[derive(Deserialize)]
pub struct UnresolvedReferenceReq {
    /// The reference as the file holds it, 1 to 1024 characters.
    pub name: String,
    /// How many times the file is used. Default 1, at most 1000000.
    pub occurrences: Option<i32>,
    /// `model` (the default), `assembly` or `drawing`.
    pub kind: Option<String>,
    /// The uses of each BOM type other than `normal`, as a map of type word to count. A use that
    /// the map does not name is `normal`.
    #[serde(default)]
    pub bom_types: Option<std::collections::BTreeMap<String, i32>>,
}

/// One version that a check-in uses (`references`).
#[derive(Deserialize)]
pub struct ReferenceReq {
    pub version_id: Uuid,
    /// How many times the version is used. Default 1, at most 1000000.
    pub occurrences: Option<i32>,
    /// `model` (the default), `assembly` or `drawing`.
    pub kind: Option<String>,
    /// The uses of each BOM type other than `normal`, as a map of type word to count. A use that
    /// the map does not name is `normal`.
    #[serde(default)]
    pub bom_types: Option<std::collections::BTreeMap<String, i32>>,
}

/// The `offset` and `limit` of a reference list. `offset` defaults to 0, and `limit` to 100 and
/// is at most 1000.
#[derive(Deserialize)]
pub struct ReferencePageQuery {
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
pub struct SetPropertyReq {
    pub value: serde_json::Value,
    pub value_type: Option<String>,
}

#[derive(Deserialize)]
pub struct ReleaseReq {
    /// The version the caller means to release. It must still be the newest
    /// (409 otherwise). Default: the newest version.
    pub version_id: Option<Uuid>,
    pub label: Option<String>,
    pub note: Option<String>,
    /// Explicit assignees for the approval request when release is gated on
    /// approval: active users of the org only. Empty/default routes to the
    /// org's active editors/admins.
    pub assignee_ids: Option<Vec<Uuid>>,
    /// "production" (the default) or "preliminary". A preliminary release gets a label P1, P2 and so on,
    /// and does not mark the item released.
    pub kind: Option<String>,
}

#[derive(Deserialize)]
pub struct CommentReq {
    pub body: String,
}

/// A live lease as the API shows it: the holder (`user_id`, `display_name`, `email`), `workstation`,
/// `session`, `acquired_at` and `lease_expires_at`. `GET /items/{id}` sends it as `lease`, and the
/// `held_elsewhere` refusal sends it as `lock`.
pub(crate) fn lease_json(h: &pdm_db::LeaseHolder) -> serde_json::Value {
    serde_json::json!({
        "user_id": h.user_id,
        "display_name": h.display_name,
        "email": h.email,
        "workstation": h.workstation,
        "session": h.session,
        "acquired_at": h.acquired_at,
        "lease_expires_at": h.lease_expires_at,
    })
}

/// The 409 for a live lease held by another holder: `error.reason` is `held_elsewhere`, and `lock`
/// names the holder (user id, display name, email, workstation, session and times). `lock` is null when the
/// lease ended meanwhile.
async fn held_elsewhere(state: &AppState, item_id: Uuid) -> Result<Response, AppError> {
    let holder = pdm_db::get_lease_holder(&state.pool, item_id).await?;
    let (message, lock) = match holder {
        Some(h) => {
            let who = if h.display_name.is_empty() {
                h.email.clone()
            } else {
                h.display_name.clone()
            };
            let message = format!(
                "item is locked by another user or workstation: checked out by {who} on {}",
                h.workstation
            );
            let lock = lease_json(&h);
            (message, lock)
        }
        None => (
            "item is locked by another user or workstation".to_string(),
            serde_json::Value::Null,
        ),
    };
    let body = serde_json::json!({
        "error": { "code": "conflict", "reason": "held_elsewhere", "message": message },
        "lock": lock,
    });
    Ok((StatusCode::CONFLICT, Json(body)).into_response())
}

/// POST /items/{item_id}/checkout
pub async fn checkout(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<CheckoutReq>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    require_item_in_org(&state, org, item_id).await?;
    let workstation = pdm_core::lease_text(body.workstation.as_deref(), "workstation")?;
    let session = pdm_core::lease_text(body.session.as_deref(), "session")?;

    // The file record may not exist before the first check-in.
    let file = pdm_db::get_file(&state.pool, item_id).await?;
    let head = match &file {
        Some(f) => pdm_db::get_head_version(&state.pool, f.id).await?,
        None => None,
    };
    let base_version_id = head.as_ref().map(|v| v.id);

    let Some(lock) = pdm_db::acquire_lock(
        &state.pool,
        item_id,
        user.id,
        &workstation,
        &session,
        base_version_id,
        state.lease_hours,
    )
    .await?
    else {
        return held_elsewhere(&state, item_id).await;
    };

    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.checkout",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "workstation": workstation, "base_version_id": base_version_id })),
    )
    .await?;

    Ok(Json(serde_json::json!({
        "lock": lock,
        "base_version": head,
    }))
    .into_response())
}

/// DELETE /items/{item_id}/checkout?workstation=&session=&force=&reason=
///
/// The holder releases its lease. `force` lets the same user release a lease from another
/// workstation or session, and lets an admin release anyone's lease. With no live lease the answer
/// is `released: false`, so a retry after a lost answer does not fail. An admin who releases
/// another user's lease must name a `reason`; the audit row records it.
pub async fn undo_checkout(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Query(query): Query<UndoCheckoutQuery>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    require_item_in_org(&state, org, item_id).await?;
    let workstation = pdm_core::lease_text(query.workstation.as_deref(), "workstation")?;
    let session = pdm_core::lease_text(query.session.as_deref(), "session")?;
    let workstation = (!workstation.is_empty()).then_some(workstation);
    let lock = pdm_db::get_lock(&state.pool, item_id).await?;
    let decision = pdm_core::undo_checkout_decision(
        lock.as_ref(),
        user.id,
        workstation.as_deref(),
        &session,
        query.force.unwrap_or(false),
        user.role == "admin",
    );
    let reason = pdm_core::lease_text(query.reason.as_deref(), "reason").map_err(AppError)?;
    // Breaking someone else's lease leaves a reason in the audit log. The same user's own lease
    // from another workstation needs none.
    if decision == pdm_core::UndoCheckout::ReleaseForced
        && lock.as_ref().is_some_and(|l| l.user_id != user.id)
        && reason.is_empty()
    {
        return Err(AppError(PdmError::BadRequest(
            "releasing another user's lease needs a reason".into(),
        )));
    }
    let lock = match decision {
        pdm_core::UndoCheckout::NothingHeld => {
            return Ok(Json(serde_json::json!({ "ok": true, "released": false })).into_response());
        }
        pdm_core::UndoCheckout::Refuse => return held_elsewhere(&state, item_id).await,
        pdm_core::UndoCheckout::Release | pdm_core::UndoCheckout::ReleaseForced => {
            // The decision read `lock`; the delete uses its row id, so a lease taken meanwhile stays.
            let Some(lock) = lock else {
                return Ok(
                    Json(serde_json::json!({ "ok": true, "released": false })).into_response()
                );
            };
            lock
        }
    };
    if !pdm_db::delete_lock(&state.pool, lock.id).await? {
        return Ok(Json(serde_json::json!({ "ok": true, "released": false })).into_response());
    }

    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.undo_checkout",
        "item",
        Some(item_id),
        Some(serde_json::json!({
            "holder": lock.user_id,
            "workstation": lock.workstation,
            "session": lock.session,
            "forced": decision == pdm_core::UndoCheckout::ReleaseForced,
            "reason": reason,
        })),
    )
    .await?;

    Ok(Json(serde_json::json!({ "ok": true, "released": true })).into_response())
}

/// POST /items/{item_id}/checkin
pub async fn checkin(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<CheckinReq>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    require_item_in_org(&state, org, item_id).await?;
    // The server stores the file name on the first check-in only, so only that check-in checks it.
    // An empty file name is allowed. The item then has no path.
    if let Some(name) = body.filename.as_deref().filter(|n| !n.is_empty())
        && pdm_db::get_file(&state.pool, item_id).await?.is_none()
    {
        pdm_core::check_name("File", name)?;
    }
    // The client reported its references when it sent either list, also as an empty list.
    let references_reported = body.references.is_some() || body.unresolved_references.is_some();
    // The references are checked before anything is written. Each one must be an existing version
    // of this organization. A new version cannot be one of them, because it does not exist yet.
    let references: Vec<pdm_core::VersionReference> = body
        .references
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let occurrences = r.occurrences.unwrap_or(1);
            let kind = r.kind.unwrap_or_else(|| "model".to_string());
            let bom_types =
                pdm_core::BomTypeCounts::from_map(occurrences, &kind, r.bom_types.as_ref())
                    .map_err(|m| {
                        AppError(PdmError::Validation(format!(
                            "reference to version {}: {m}",
                            r.version_id
                        )))
                    })?;
            Ok(pdm_core::VersionReference {
                version_id: r.version_id,
                occurrences,
                kind,
                bom_types,
            })
        })
        .collect::<Result<_, AppError>>()?;
    pdm_core::validate_version_references(&references)?;
    let unresolved: Vec<pdm_core::UnresolvedReference> = body
        .unresolved_references
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let occurrences = r.occurrences.unwrap_or(1);
            let kind = r.kind.unwrap_or_else(|| "model".to_string());
            let bom_types =
                pdm_core::BomTypeCounts::from_map(occurrences, &kind, r.bom_types.as_ref())
                    .map_err(|m| {
                        AppError(PdmError::Validation(format!(
                            "unresolved reference {}: {m}",
                            r.name
                        )))
                    })?;
            Ok(pdm_core::UnresolvedReference {
                name: r.name,
                occurrences,
                kind,
                bom_types,
            })
        })
        .collect::<Result<_, AppError>>()?;
    pdm_core::validate_unresolved_references(&unresolved)?;
    pdm_core::check_reference_total(references.len(), unresolved.len())?;
    let ids: Vec<Uuid> = references.iter().map(|r| r.version_id).collect();
    if !ids.is_empty() {
        let found = pdm_db::version_ids_in_org(&state.pool, org, &ids).await?;
        if let Some(missing) = ids.iter().find(|id| !found.contains(id)) {
            return Err(AppError(PdmError::Validation(format!(
                "version {missing} is not a version of this organization, or it does not exist"
            ))));
        }
    }
    let workstation = pdm_core::lease_text(body.workstation.as_deref(), "workstation")?;
    let session = pdm_core::lease_text(body.session.as_deref(), "session")?;
    let workstation = (!workstation.is_empty()).then_some(workstation);
    let keep_lease = body.keep_lease.unwrap_or(false);

    // 1. Verify the lease is held by this holder (a quick refusal; checked again in step 4)
    let lock = pdm_db::get_lock(&state.pool, item_id)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::conflict_because(
                "not_checked_out",
                "no active checkout",
            ))
        })?;
    if !pdm_core::checkin_allowed(&lock, user.id, workstation.as_deref(), &session) {
        return held_elsewhere(&state, item_id).await;
    }

    let filename = body.filename.clone().unwrap_or_default();
    let mime = body
        .mime_type
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_string());

    // 3. Verify blob integrity (the store, before the transaction)
    let blob = pdm_db::get_blob_by_sha(&state.pool, org, &body.sha256)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::IntegrityMismatch {
                expected: body.sha256.clone(),
                actual: "not_found".into(),
            })
        })?;
    state.store.verify_by_sha(&body.sha256).await.map_err(|e| {
        AppError(PdmError::IntegrityMismatch {
            expected: body.sha256.clone(),
            actual: e.to_string(),
        })
    })?;

    // 4. The lease check, the base check (step 2), the file record, the version and the lease
    //    release (step 5), as one transaction: parallel check-ins of one item run one at a time.
    let commit_msg = body.commit_message.unwrap_or_default();
    let native_format = std::path::Path::new(&filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let new_version = body.new_version.unwrap_or(false);
    let lease = pdm_db::CheckinLease {
        workstation: workstation.as_deref(),
        session: &session,
        keep: keep_lease,
        lease_hours: state.lease_hours,
    };
    let checked_in = match pdm_db::checkin_version(
        &state.pool,
        item_id,
        user.id,
        &filename,
        &mime,
        body.base_version,
        blob.id,
        &commit_msg,
        &native_format,
        new_version,
        &lease,
        &references,
        &unresolved,
        references_reported,
        body.own_bodies,
    )
    .await?
    {
        pdm_db::CheckinResult::Done(checked_in) => *checked_in,
        pdm_db::CheckinResult::NoActiveCheckout => {
            return Err(AppError(PdmError::conflict_because(
                "not_checked_out",
                "no active checkout",
            )));
        }
        pdm_db::CheckinResult::HeldElsewhere(_) => return held_elsewhere(&state, item_id).await,
    };
    let version = checked_in.version;
    let head = checked_in.previous_head;
    let kept_lock = checked_in.lock;

    // 4b. Enqueue background analysis (measurements via `solvecraft-cli eval`),
    //     thumbnail rendering (`solvecraft-cli snapshot`) and the interactive 3D
    //     model export (`solvecraft-cli run --out model.obj`). The jobs are
    //     independent so a missing CLI does not block analysis; the worker
    //     stores each result on the version when it succeeds.
    let job_payload =
        serde_json::json!({ "version_id": version.id, "item_id": item_id, "filename":filename });
    let _ = pdm_db::enqueue_job(&state.pool, org, "design.analyze", &job_payload).await;
    let _ = pdm_db::enqueue_job(&state.pool, org, "preview.render", &job_payload).await;
    let _ = pdm_db::enqueue_job(&state.pool, org, "preview.model", &job_payload).await;
    // Inventor, FreeCAD, Rhino, STEP and IGES files are additionally restated as STEP
    // (the worker's `cad.convert` job), so the portal and SolidCraft can open or download
    // the part without the native format.
    if pdm_core::is_cad_convert_path(&filename) {
        let _ = pdm_db::enqueue_job(&state.pool, org, "cad.convert", &job_payload).await;
    }

    // 4c. Flag any NC program for this item that isn't based on the new version as potentially
    //     outdated (the source design changed). Only a new major version does this: revisions
    //     within a version stay compatible by definition. Best-effort: MFG is optional.
    if new_version {
        let _ = pdm_db::flag_outdated_nc_programs(&state.pool, org, item_id, version.id).await;
        // A new CAD version supersedes any laser nest that pinned the old one.
        if let Some(old_head) = &head {
            let _ = pdm_db::mark_laser_nests_stale_for_version(
                &state.pool,
                org,
                old_head.id,
                "a new CAD version was checked in",
            )
            .await;
        }
    }

    // 5. (The lease was released in step 4's transaction.)

    // 6. Audit
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.checkin",
        "item",
        Some(item_id),
        Some(serde_json::json!({
            "version_seq": version.seq,
            "version": version.version,
            "revision": version.revision,
            "commit_message": commit_msg,
            "sha256": body.sha256,
            "kept_lease": keep_lease
        })),
    )
    .await?;

    // 6b. The check-in goes out as a webhook message (issue #189): the version the check-in made.
    //     Best effort: a failed queue does not refuse a check-in that is already stored.
    let user_name = if user.display_name.trim().is_empty() {
        user.email.as_str()
    } else {
        user.display_name.as_str()
    };
    let _ = pdm_db::enqueue_outbox(
        &state.pool,
        org,
        "item.checked_in",
        &serde_json::json!({
            "item_id": item_id,
            "version_id": version.id,
            "seq": version.seq,
            "version": version.version,
            "revision": version.revision,
            "filename": filename,
            "commit_message": commit_msg,
            "user_id": user.id,
            "user_name": user_name,
        }),
    )
    .await;

    // The new version holds the unresolved references that this check-in wrote, so their count is
    // the length of the list.
    let mut version_json =
        serde_json::to_value(&version).map_err(|e| PdmError::Internal(e.to_string()))?;
    version_json["unresolved_references"] = serde_json::json!(unresolved.len());
    Ok(Json(serde_json::json!({ "version": version_json, "lock": kept_lock })).into_response())
}

/// PUT /blobs: upload raw bytes, content-addressed by SHA-256. The server writes the bytes to the
/// store as they arrive (`blob_upload::store_upload`), so its memory does not grow with the upload.
pub async fn upload_blob(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Result<Response, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let (sha, size) = match crate::blob_upload::store_upload(
        &state.store,
        &headers,
        body,
        state.max_upload,
    )
    .await
    {
        Ok(stored) => stored,
        Err(answer) => return Ok(*answer),
    };
    let storage_key = sha.clone();

    let blob = pdm_db::upload_blob(
        &state.pool,
        org,
        &sha,
        i64::try_from(size).map_err(|_| PdmError::Validation("file too large".into()))?,
        &storage_key,
    )
    .await?;

    Ok(Json(serde_json::json!({ "blob": blob })).into_response())
}

/// GET /versions/{version_id}/blob
pub async fn download_version_blob(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Response, AppError> {
    owned_version_source(&state, &authed, version_id).await?;
    version_blob_response(&state, version_id).await
}

async fn version_blob_response(state: &AppState, version_id: Uuid) -> Result<Response, AppError> {
    let version = pdm_db::get_version(&state.pool, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))?;

    let blob = pdm_db::get_blob_by_id(&state.pool, version.blob_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("blob for version".into())))?;

    let (size, body) = crate::blob_download::stored_body(&state.store, &blob.sha256).await?;

    let digest = format!("sha-256={}", blob.sha256);
    let response = axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/octet-stream")
        .header("content-length", size.to_string())
        .header("content-digest", digest)
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))?;

    Ok(response)
}

/// GET /versions/{version_id}/derived-step — the converted STEP the `cad.convert` job
/// stored for a version (Inventor, FreeCAD, Rhino, STEP and IGES check-ins), if any.
pub async fn download_version_derived_step(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Response, AppError> {
    owned_version_source(&state, &authed, version_id).await?;
    let derived = pdm_db::get_derived_step(&state.pool, version_id)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::NotFound(format!(
                "version {version_id} has no converted STEP"
            )))
        })?;

    let (size, body) = crate::blob_download::stored_body(&state.store, &derived.sha256).await?;
    let digest = format!("sha-256={}", derived.sha256);
    let response = axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/octet-stream")
        .header("content-length", size.to_string())
        .header("content-digest", digest)
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))?;
    Ok(response)
}

/// GET /versions/{version_id}/model — the interactive 3D model (OBJ mesh) the
/// `preview.model` job exported for a version, if any. The portal's Preview tab
/// loads it into a WebGL viewer; 404 says why there is none (`model_error`).
pub async fn download_version_model(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Response, AppError> {
    owned_version_source(&state, &authed, version_id).await?;
    let version = pdm_db::get_version(&state.pool, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))?;
    let Some(sha) = version.model_sha256.clone() else {
        let why = version
            .model_error
            .as_deref()
            .map(|e| format!(" (the model job recorded: {e})"))
            .unwrap_or_default();
        return Err(AppError(PdmError::NotFound(format!(
            "version {version_id} has no 3D model{why}",
        ))));
    };
    let (size, body) = crate::blob_download::stored_body(&state.store, &sha).await?;
    let digest = format!("sha-256={sha}");
    let response = axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/octet-stream")
        .header("content-length", size.to_string())
        .header("content-digest", digest)
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))?;
    Ok(response)
}

/// POST /versions/{version_id}/model — queue the interactive 3D model export
/// for a version (the `preview.model` worker job), reusing a queued or running
/// one for the same version. Mirrors `regenerate_preview`: the portal calls it
/// when a version has no model and the file type supports one.
pub async fn request_version_model(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let source = owned_version_source(&state, &authed, version_id).await?;
    if pdm_core::preview_plan(&source.filename) == pdm_core::PreviewPlan::Skip {
        return Err(AppError(PdmError::Validation(
            "this file type has no server-exported 3D model".into(),
        )));
    }
    if !std::env::var("PDM_SOLVECRAFT_CLI").is_ok_and(|p| !p.trim().is_empty()) {
        return Err(AppError(PdmError::BadRequest(
            "SolidCraft CLI is not configured".into(),
        )));
    }
    let job = pdm_db::queue_preview_model(&state.pool, authed.org_id, version_id, &source).await?;
    pdm_db::record_audit(
        &state.pool,
        authed.org_id,
        Some(user.id),
        "",
        "version.export_model",
        "version",
        Some(version_id),
        None,
    )
    .await?;
    Ok(Json(serde_json::json!({"job":job})))
}

async fn owned_version_source(
    state: &AppState,
    authed: &Authed,
    version_id: Uuid,
) -> Result<pdm_db::VersionSource, AppError> {
    pdm_db::version_source(&state.pool, authed.org_id, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))
}

/// Metadata and progress for a native artifact; source versions remain immutable.
pub async fn solidcraft_conversion_status(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let source = owned_version_source(&state, &authed, version_id).await?;
    let artifact = pdm_db::get_solidcraft_artifact(&state.pool, version_id).await?;
    let job = match artifact.job_id {
        Some(id) => pdm_db::get_job(&state.pool, id, authed.org_id).await?,
        None => None,
    };
    Ok(Json(
        serde_json::json!({"version_id":version_id,"filename":pdm_core::solidcraft_artifact_filename(&source.filename,source.seq),"artifact":artifact,"job":job}),
    ))
}

pub async fn request_solidcraft_conversion(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let source = owned_version_source(&state, &authed, version_id).await?;
    if !pdm_core::can_convert_to_solidcraft(&source.filename) {
        return Err(AppError(PdmError::Validation(
            "this file type does not need or support SolidCraft conversion".into(),
        )));
    }
    // A conversion needs Dutchman (the native formats with feature history) or the
    // SolidCraft CLI (meshes, IGES). Dutchman counts as available when it is
    // configured or the PDM may pull the latest release for it.
    let has_cli = std::env::var("PDM_SOLVECRAFT_CLI").is_ok_and(|p| !p.trim().is_empty());
    let has_dutchman = std::env::var(pdm_update::DUTCHMAN_CLI_ENV)
        .is_ok_and(|p| !p.trim().is_empty())
        || !pdm_update::dutchman_update_disabled();
    if !has_cli && !has_dutchman {
        return Err(AppError(PdmError::BadRequest(
            "SolidCraft conversion is not configured (no CAD CLI, and Dutchman updates are disabled)".into(),
        )));
    }
    pdm_db::queue_solidcraft_conversion(&state.pool, authed.org_id, version_id, &source).await?;
    pdm_db::record_audit(
        &state.pool,
        authed.org_id,
        Some(user.id),
        "",
        "version.convert_solidcraft",
        "version",
        Some(version_id),
        None,
    )
    .await?;
    solidcraft_conversion_status(State(state), Extension(authed), Path(version_id)).await
}

pub async fn download_solidcraft_artifact(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let source = owned_version_source(&state, &authed, version_id).await?;
    let artifact = pdm_db::get_solidcraft_artifact(&state.pool, version_id).await?;
    let sha = artifact.sha256.ok_or_else(|| {
        AppError(PdmError::NotFound(
            "SolidCraft artifact is not ready".into(),
        ))
    })?;
    let (size, body) = crate::blob_download::stored_body(&state.store, &sha).await?;
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/octet-stream")
        .header("content-length", size.to_string())
        .header("content-digest", format!("sha-256={sha}"))
        .header(
            "content-disposition",
            format!(
                "attachment; filename=\"{}\"",
                pdm_core::solidcraft_artifact_filename(&source.filename, source.seq)
            ),
        )
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))
}

#[derive(sqlx::FromRow)]
struct PublicDesignRow {
    seq: i32,
    blob_id: Uuid,
    native_format: String,
    filename: String,
    derived_solidcraft_sha256: Option<String>,
}

/// The file a design link serves for a version: the derived .sc artifact's name and bytes when
/// one exists, otherwise the version's own source file.
async fn design_link_file(
    state: &AppState,
    version_id: Uuid,
) -> Result<(String, String), AppError> {
    let row = sqlx::query_as::<_, PublicDesignRow>(
        "SELECT v.seq, v.blob_id, v.native_format, f.filename, v.derived_solidcraft_sha256 \
         FROM file_versions v JOIN files f ON f.id = v.file_id WHERE v.id = $1",
    )
    .bind(version_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| AppError(PdmError::Db(e)))?
    .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))?;
    let source = pdm_core::version_filename(&row.filename, &row.native_format);
    Ok(match row.derived_solidcraft_sha256 {
        Some(sha) => (
            pdm_core::solidcraft_artifact_filename(&source, row.seq),
            sha,
        ),
        None => {
            let blob = pdm_db::get_blob_by_id(&state.pool, row.blob_id)
                .await?
                .ok_or_else(|| AppError(PdmError::NotFound("blob for version".into())))?;
            (source, blob.sha256)
        }
    })
}

/// POST /versions/{version_id}/design-link — a short-lived link to the version's design for the
/// bundled SolidCraft web editor, whose fetch sends no credentials. Checks the caller's
/// organization; the link expires after `design_link::TTL_SECS`.
pub async fn create_design_link(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    owned_version_source(&state, &authed, version_id).await?;
    let (filename, _) = design_link_file(&state, version_id).await?;
    let expires_at = chrono::Utc::now() + chrono::Duration::seconds(design_link::TTL_SECS);
    let expires = expires_at.timestamp();
    let signature = state.design_links.sign(version_id, &filename, expires);
    let url = format!(
        "/public/design/{version_id}/{}?expires={expires}&signature={signature}",
        design_link::encode_path_segment(&filename)
    );
    Ok(Json(serde_json::json!({
        "url": url,
        "filename": filename,
        "expires_at": expires_at,
    })))
}

#[derive(Deserialize)]
pub struct DesignLinkQuery {
    pub expires: Option<String>,
    pub signature: Option<String>,
}

/// GET /public/design/{version_id}/{filename}?expires=&signature= — unauthenticated design
/// download for the bundled SolidCraft web editor: the app runs in a same-origin iframe and its
/// design-link fetch sends no credentials, so the link carries an expiry and a signature from
/// `POST /versions/{version_id}/design-link` instead of a token. With a derived .sc artifact the
/// filename must match that artifact; otherwise it must match the version's own source file.
pub async fn public_design_download(
    State(state): State<AppState>,
    Path((version_id, filename)): Path<(Uuid, String)>,
    Query(link): Query<DesignLinkQuery>,
) -> Result<Response, AppError> {
    let not_found = || AppError(PdmError::NotFound("design link".into()));
    let expires = link
        .expires
        .as_deref()
        .and_then(|e| e.parse::<i64>().ok())
        .ok_or_else(not_found)?;
    let signature = link.signature.as_deref().ok_or_else(not_found)?;
    match state.design_links.verify(
        version_id,
        &filename,
        expires,
        signature,
        chrono::Utc::now().timestamp(),
    ) {
        Ok(()) => {}
        Err(design_link::LinkError::Invalid) => return Err(not_found()),
        Err(design_link::LinkError::Expired) => {
            return Err(AppError(PdmError::Forbidden(
                "design link has expired; open the design again".into(),
            )));
        }
    }
    let (expected, sha) = design_link_file(&state, version_id).await?;
    if filename != expected {
        return Err(not_found());
    }
    let (size, body) = crate::blob_download::stored_body(&state.store, &sha).await?;
    let response = axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/octet-stream")
        .header("content-length", size.to_string())
        .header("content-digest", format!("sha-256={sha}"))
        .header("cache-control", "no-store")
        .header(
            "content-disposition",
            format!("attachment; filename=\"{expected}\""),
        )
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    Ok(response)
}

pub async fn regenerate_preview(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let source = owned_version_source(&state, &authed, version_id).await?;
    if pdm_core::preview_plan(&source.filename) == pdm_core::PreviewPlan::Skip {
        return Err(AppError(PdmError::Validation(
            "this file type has no server-rendered preview".into(),
        )));
    }
    if !std::env::var("PDM_SOLVECRAFT_CLI").is_ok_and(|p| !p.trim().is_empty()) {
        return Err(AppError(PdmError::BadRequest(
            "SolidCraft CLI is not configured".into(),
        )));
    }
    let job = pdm_db::queue_preview_render(&state.pool, authed.org_id, version_id, &source).await?;
    pdm_db::record_audit(
        &state.pool,
        authed.org_id,
        Some(user.id),
        "",
        "version.regenerate_preview",
        "version",
        Some(version_id),
        None,
    )
    .await?;
    Ok(Json(serde_json::json!({"job":job})))
}

/// Render a PNG thumbnail response from a version's recorded thumbnail blob.
async fn version_thumbnail_response(
    state: &AppState,
    version: &pdm_core::FileVersion,
) -> Result<Response, AppError> {
    let Some(sha) = version.thumbnail_sha256.clone() else {
        let why = version
            .thumbnail_error
            .as_deref()
            .map(|e| format!(" (the preview job recorded: {e})"))
            .unwrap_or_default();
        return Err(AppError(PdmError::NotFound(format!(
            "version {} has no thumbnail{why}",
            version.id
        ))));
    };
    let (size, body) = crate::blob_download::stored_body(&state.store, &sha).await?;
    let digest = format!("sha-256={sha}");
    let response = axum::http::Response::builder()
        .status(200)
        .header("content-type", "image/png")
        .header("content-length", size.to_string())
        .header("content-digest", digest)
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))?;
    Ok(response)
}

/// GET /versions/{version_id}/thumbnail — the rendered PNG preview of a version.
pub async fn download_version_thumbnail(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Response, AppError> {
    owned_version_source(&state, &authed, version_id).await?;
    let version = pdm_db::get_version(&state.pool, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))?;
    version_thumbnail_response(&state, &version).await
}

/// GET /items/{item_id}/thumbnail — the rendered PNG preview of the head version.
pub async fn download_item_thumbnail(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Response, AppError> {
    owned_item(&state, require_org(&authed), item_id).await?;
    let file = pdm_db::get_file(&state.pool, item_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("file not found".into())))?;
    let head = pdm_db::get_head_version(&state.pool, file.id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("no versions".into())))?;
    version_thumbnail_response(&state, &head).await
}

/// PUT /versions/{version_id}/thumbnail — store a client-rendered preview image for a version.
///
/// solidCraft renders a PNG preview of the design itself and uploads it here, so a thumbnail
/// exists even when the server's own render worker (`solvecraft-cli snapshot`) is unavailable —
/// the PDM-only dev image runs without the CLI. The stored image is served back by
/// `GET /versions/{version_id}/thumbnail` and, for the head version, `GET /items/{item_id}/thumbnail`.
pub async fn upload_version_thumbnail(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
    body: Bytes,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    if body.is_empty() {
        return Err(AppError(PdmError::Validation("empty image".into())));
    }
    if body.len() as u64 > state.max_upload {
        return Err(AppError(PdmError::Validation(format!(
            "thumbnail size {} exceeds limit {}",
            body.len(),
            state.max_upload
        ))));
    }
    // The version must be one of the organization's.
    owned_version_source(&state, &authed, version_id).await?;

    let (sha, size) = state
        .store
        .put_content_addressed(&body)
        .await
        .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
    let size_i64 =
        i64::try_from(size).map_err(|_| PdmError::Validation("image too large".into()))?;
    let storage_key = sha.clone();
    pdm_db::upload_blob(&state.pool, org, &sha, size_i64, &storage_key)
        .await
        .map_err(AppError)?;
    pdm_db::store_thumbnail(&state.pool, version_id, &sha, size_i64)
        .await
        .map_err(AppError)?;

    Ok(serde_json::json!({
        "ok": true,
        "version_id": version_id,
        "thumbnail_sha256": sha,
        "thumbnail_size_bytes": size_i64
    })
    .into())
}

/// GET /items/{item_id}/comments
pub async fn list_comments(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    owned_item(&state, require_org(&authed), item_id).await?;
    let comments = pdm_db::list_comments(&state.pool, item_id).await?;
    Ok(serde_json::json!({ "comments": comments }).into())
}

/// POST /items/{item_id}/comments
pub async fn add_comment(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<CommentReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let text = body.body.trim();
    if text.is_empty() {
        return Err(AppError(PdmError::Validation("empty comment".into())));
    }
    let comment = pdm_db::add_comment(&state.pool, org, item_id, user.id, text).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.comment",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "body": text })),
    )
    .await?;
    Ok(serde_json::json!({ "comment": comment }).into())
}

/// GET /items/{item_id}/revisions: every release of the item, of both kinds, in release order. Each
/// has `kind` ("production" or "preliminary") and the snapshot of the values it released (null for
/// a release made before snapshots).
pub async fn list_revisions(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let revisions = pdm_db::list_revisions(&state.pool, item_id).await?;
    // The documents each release pinned (issue #83): owned and shared documents of the part at
    // their exact versions. Releases made before part documents keep an empty list.
    let docs = pdm_db::revision_documents(&state.pool, org, item_id).await?;
    let mut out: Vec<serde_json::Value> = Vec::with_capacity(revisions.len());
    for r in &revisions {
        let mut v = serde_json::to_value(r).unwrap_or_else(|_| serde_json::json!({}));
        if let Some(o) = v.as_object_mut() {
            o.insert(
                "documents".into(),
                serde_json::json!(
                    docs.iter()
                        .filter(|d| d.revision_id == r.id)
                        .map(|d| serde_json::json!({
                            "document_id": d.document_id,
                            "part_number": d.part_number,
                            "role": d.role,
                            "shared": d.shared,
                            "filename": d.filename,
                            "version_id": d.version_id,
                            "seq": d.seq,
                            "sha256": d.sha256,
                        }))
                        .collect::<Vec<_>>()
                ),
            );
        }
        out.push(v);
    }
    Ok(serde_json::json!({ "revisions": out }).into())
}

/// Query of `GET /items/{item_id}/revisions/compare`.
#[derive(Deserialize)]
pub struct CompareRevisionsQuery {
    /// The release to compare from.
    pub a: Uuid,
    /// The release to compare to.
    pub b: Uuid,
}

/// The header and the lines of one release for a BOM comparison. 404 for an unknown release, 400
/// with reason `not_this_item` for a release of another item, and 409 with reason `no_bom` for a
/// release with no BOM recorded.
async fn compare_release(
    state: &AppState,
    org: Uuid,
    item_id: Uuid,
    revision_id: Uuid,
) -> Result<(pdm_db::BomHeader, Vec<pdm_core::BomLine>), AppError> {
    let (header, lines) = pdm_db::release_bom(&state.pool, org, revision_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("release {revision_id}"))))?;
    if header.item_id != item_id {
        return Err(AppError(PdmError::BadRequestBecause {
            reason: "not_this_item",
            message: format!(
                "Release {revision_id} is not a release of this item. Choose two releases of this item."
            ),
        }));
    }
    if header.bom_recorded_at.is_none() {
        let label = header.label.clone().unwrap_or_default();
        return Err(AppError(PdmError::ConflictBecause {
            reason: "no_bom",
            message: format!(
                "Release {label} has no recorded BOM. Compare two releases that recorded a BOM."
            ),
        }));
    }
    Ok((header, lines))
}

/// GET /items/{item_id}/revisions/compare?a={id}&b={id}: the level 1 BOMs of two releases of one
/// item, as each release froze them. The answer has the header of each release, the entries of
/// `pdm_core::bom_compare` and the count of each status. 404, 400 and 409 as `compare_release`.
pub async fn compare_revisions(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Query(q): Query<CompareRevisionsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let (header_a, lines_a) = compare_release(&state, org, item_id, q.a).await?;
    let (header_b, lines_b) = compare_release(&state, org, item_id, q.b).await?;
    let entries = pdm_core::bom_compare(&lines_a, &lines_b);
    let count = |status: &str| entries.iter().filter(|e| e.status == status).count();
    Ok(serde_json::json!({
        "a": header_a,
        "b": header_b,
        "entries": entries,
        "counts": {
            "added": count("added"),
            "removed": count("removed"),
            "changed": count("changed"),
            "same": count("same"),
        },
    })
    .into())
}

/// GET /items/{item_id}/revisions/{label}/blob — original design bytes pinned by the release.
pub async fn download_revision_blob(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, label)): Path<(Uuid, String)>,
) -> Result<Response, AppError> {
    owned_item(&state, require_org(&authed), item_id).await?;
    let version_id = pdm_db::released_version_id(&state.pool, item_id, &label)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("revision {label}"))))?;
    version_blob_response(&state, version_id).await
}

/// GET /items/{item_id}/revisions/next: the label the next release gets when it names none.
/// The next production label follows production labels only (A to Z, then AA). It skips labels in
/// use and labels that pending approval requests ask for. `?kind=preliminary` asks for the next P
/// label. The portal shows it in the release dialog, so the portal and the server never pick
/// different labels.
pub async fn next_revision(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Query(q): Query<NextRevisionQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let kind = release_kind(q.kind.as_deref())?;
    let label = pdm_db::next_revision_label(&state.pool, org, item_id, kind).await?;
    Ok(serde_json::json!({ "label": label, "kind": kind.as_str() }).into())
}

/// Query of `GET /items/{item_id}/revisions/next`.
#[derive(Deserialize)]
pub struct NextRevisionQuery {
    /// `?kind=preliminary` asks for the next P label.
    pub kind: Option<String>,
}

/// GET /items/{item_id}/where-used: the NC programs, nests and production jobs that pin a
/// version of this item, each with the version it uses. Any member who can open the item can
/// read it.
pub async fn item_where_used(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let mut used = pdm_db::where_used(&state.pool, org, item_id).await?;
    if !sees_unreleased(&authed) {
        used.nc_programs.retain(|p| p.released);
    }
    Ok(serde_json::json!({ "where_used": used, "limit": pdm_db::WHERE_USED_LIMIT }).into())
}

/// Query of `GET /items/{item_id}/impact`: the optional `op` the breaks are reported for.
#[derive(Deserialize)]
pub struct ImpactQuery {
    /// `rename`, `move` or `revise`. Without it the view carries no breaks.
    pub op: Option<String>,
}

/// GET /items/{item_id}/impact?op=rename|move|revise — what the item affects (issue #184): the
/// assemblies and drawings that use its versions, the NC programs, nests, production jobs and
/// document parts that pin or link it, and the links held by name that a rename or a move can
/// leave unresolvable. Any member who can open the item can read it; below editor, unreleased
/// NC programs are left out, as in the where-used list.
///
/// With `?op=`, the answer also carries `breaks`: the links the operation breaks. `revise` lists
/// the assemblies, NC programs and nests that pin the head version; `rename` breaks nothing (a
/// part number is not a name a link is held by); `move` lists the links held by name. An unknown
/// `op` answers `400`.
pub async fn item_impact(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Query(q): Query<ImpactQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let mut impact = pdm_db::item_impact(&state.pool, org, item_id).await?;
    if !sees_unreleased(&authed) {
        impact.nc_programs.retain(|p| p.released);
    }
    let mut body = serde_json::json!({ "impact": impact, "limit": pdm_db::WHERE_USED_LIMIT });
    if let Some(op_text) = q.op.as_deref() {
        let op = pdm_db::ImpactOp::parse(op_text).ok_or_else(|| {
            AppError(PdmError::BadRequest(
                "op must be rename, move or revise".to_string(),
            ))
        })?;
        // A revise compares the pinned versions with the seq of the item's head version.
        let head_seq = if op == pdm_db::ImpactOp::Revise {
            match pdm_db::get_file(&state.pool, item_id).await? {
                Some(file) => pdm_db::get_head_version(&state.pool, file.id)
                    .await?
                    .map(|v| v.seq),
                None => None,
            }
        } else {
            None
        };
        body["breaks"] = serde_json::json!(pdm_db::impact_breaks(&impact, op, head_seq));
    }
    Ok(Json(body).into())
}

/// Body of `POST /items/{item_id}/relink`.
#[derive(Deserialize)]
pub struct RelinkReq {
    /// The version of the item to point the users at. Defaults to the head version.
    pub to_version_id: Option<Uuid>,
    /// The items to re-link. Omitted: every user that qualifies. Given: exactly these, each
    /// must be a user of the item, else the request is refused before anything is written.
    pub item_ids: Option<Vec<Uuid>>,
}

/// POST /items/{item_id}/relink — point the users of the item at one of its versions (issue
/// #184). Every item whose head version uses an older version of the item gets a new revision of
/// its own (the same bytes) whose references point at `to_version_id` (the head by default).
/// Items that are checked out, released, already up to date or archived are skipped, each with
/// its reason; the answer names what was re-linked and what was not. Editors only.
pub async fn relink_item(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<RelinkReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    owned_item(&state, org, item_id).await?;
    let outcome = pdm_db::relink_item(
        &state.pool,
        org,
        user.id,
        item_id,
        body.to_version_id,
        body.item_ids.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({
        "target": outcome.target,
        "relinked": outcome.relinked,
        "skipped": outcome.skipped,
    })
    .into())
}

/// GET /items/{item_id}/versions
pub async fn list_item_versions(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    owned_item(&state, require_org(&authed), item_id).await?;
    let file = pdm_db::get_file(&state.pool, item_id).await?;
    let versions = match file {
        Some(f) => pdm_db::list_version_details(&state.pool, f.id).await?,
        None => vec![],
    };
    Ok(serde_json::json!({ "versions": versions }).into())
}

/// The `offset` and `limit` of a reference list, checked.
fn reference_page(query: &ReferencePageQuery) -> Result<(i64, i64), AppError> {
    let offset = query.offset.unwrap_or(0);
    let limit = query.limit.unwrap_or(100);
    if offset < 0 {
        return Err(AppError(PdmError::Validation(
            "offset must be 0 or more".into(),
        )));
    }
    if !(1..=1000).contains(&limit) {
        return Err(AppError(PdmError::Validation(
            "limit must be from 1 to 1000".into(),
        )));
    }
    Ok((offset, limit))
}

/// 404 for a version that does not exist in `org`, or that belongs to another organization.
async fn require_version_in_org(
    state: &AppState,
    org: Uuid,
    version_id: Uuid,
) -> Result<(), AppError> {
    if pdm_db::version_ids_in_org(&state.pool, org, &[version_id])
        .await?
        .is_empty()
    {
        return Err(AppError(PdmError::NotFound(format!(
            "version {version_id}"
        ))));
    }
    Ok(())
}

/// GET /versions/{version_id}/references?offset=&limit=: the versions this version uses, each
/// with its item, its item number, its `seq`, how it is used and how many times. `total` counts
/// all of them.
pub async fn get_version_references(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
    Query(query): Query<ReferencePageQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (offset, limit) = reference_page(&query)?;
    require_version_in_org(&state, org, version_id).await?;
    let (references, total) =
        pdm_db::version_reference_page(&state.pool, org, version_id, true, offset, limit).await?;
    Ok(serde_json::json!({ "references": references, "total": total }).into())
}

/// GET /versions/{version_id}/unresolved-references?offset=&limit=: the files this version uses
/// that the PDM does not hold, sorted by name. `total` counts all of them. 404 for an unknown
/// version and for another organization's version.
pub async fn get_version_unresolved_references(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
    Query(query): Query<ReferencePageQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (offset, limit) = reference_page(&query)?;
    require_version_in_org(&state, org, version_id).await?;
    let (unresolved_references, total) =
        pdm_db::version_unresolved_page(&state.pool, org, version_id, offset, limit).await?;
    Ok(
        serde_json::json!({ "unresolved_references": unresolved_references, "total": total })
            .into(),
    )
}

/// GET /versions/{version_id}/used-by?offset=&limit=: the versions that use this version, in the
/// shape of `GET /versions/{version_id}/references`.
pub async fn get_version_used_by(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
    Query(query): Query<ReferencePageQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (offset, limit) = reference_page(&query)?;
    require_version_in_org(&state, org, version_id).await?;
    let (used_by, total) =
        pdm_db::version_reference_page(&state.pool, org, version_id, false, offset, limit).await?;
    Ok(serde_json::json!({ "used_by": used_by, "total": total }).into())
}

/// GET /versions/{version_id}: one version, in the same shape as a row of
/// `GET /items/{item_id}/versions`. It also gives the workstation that checked it in. 404 for an
/// unknown version and for another organization's version.
pub async fn get_version(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let version = pdm_db::get_version_detail(&state.pool, org, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))?;
    Ok(serde_json::json!({ "version": version }).into())
}

/// GET /versions/{version_id}/bom?offset=&limit=: the BOM of a version now. Its lines are its
/// references, each with the child's release at this moment. The lines are not stored, so a later
/// release of a child changes them. 404 for an unknown version and for another organization's.
pub async fn get_version_bom(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(version_id): Path<Uuid>,
    Query(query): Query<releases::BomPageQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (offset, limit) = releases::bom_paging(&query)?;
    let (header, lines) = pdm_db::version_bom(&state.pool, org, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))?;
    let skip_purchased =
        pdm_db::org_setting_bool(&state.pool, org, pdm_db::RELEASE_BOM_SKIP_PURCHASED_KEY).await?;
    let page = releases::bom_page(lines, offset, limit, skip_purchased);
    Ok(serde_json::json!({
        "version": header,
        "counts": page.counts,
        "warnings": page.warnings,
        "lines": page.lines,
        "total": page.total,
        "not_counted": page.not_counted,
        "offset": offset,
        "limit": limit,
    })
    .into())
}

/// Body of `POST /projects/{project_id}/restore-as-of`.
#[derive(Deserialize)]
pub struct RestoreAsOfReq {
    /// The time to restore to: RFC 3339 (`2026-12-01T14:30:00Z`), a date alone
    /// (`2026-12-01`, the start of that day in UTC) or `2026-12-01T14:30` (UTC).
    pub as_of: String,
    /// Limits the restore to this folder and its sub-folders. Default: the whole project.
    pub folder_id: Option<Uuid>,
    /// Works out the plan without checking anything in. Default: false.
    pub dry_run: Option<bool>,
    /// The check-in note of the restored versions. Default: `Restored to <date> (project restore)`.
    pub commit_message: Option<String>,
}

/// The time of a restore request: RFC 3339, a date alone (its start in UTC) or
/// `YYYY-MM-DDTHH:MM` (UTC). Anything else is a 400 that names the forms.
fn parse_as_of(value: &str) -> Result<DateTime<Utc>, AppError> {
    let value = value.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(value) {
        return Ok(at.with_timezone(&Utc));
    }
    if let Ok(at) = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M") {
        return Ok(at.and_utc());
    }
    if let Ok(day) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        && let Some(at) = day.and_hms_opt(0, 0, 0)
    {
        return Ok(at.and_utc());
    }
    Err(AppError(PdmError::BadRequest(
        "as_of must be a date or time: 2026-12-01, 2026-12-01T14:30 or 2026-12-01T14:30:00Z".into(),
    )))
}

/// POST /projects/{project_id}/restore-as-of — puts the project (or one folder of it) back to
/// the versions current at a chosen time, as new check-ins. Every item whose head is not the
/// version it held at the time gets that version checked in again, with its references, preview
/// and derived files. Items already at the time, items made after it and items with a live
/// checkout are skipped and reported. `dry_run` works out the plan without writing.
pub async fn restore_as_of(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Json(body): Json<RestoreAsOfReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    require_project_and_folder(&state, org, project_id, body.folder_id).await?;
    let as_of = parse_as_of(&body.as_of)?;
    let dry_run = body.dry_run.unwrap_or(false);
    let outcomes = pdm_db::restore_project_as_of(
        &state.pool,
        org,
        project_id,
        body.folder_id,
        as_of,
        user.id,
        body.commit_message.as_deref(),
        dry_run,
    )
    .await?;
    let restored = outcomes.iter().filter(|o| o.action == "restored").count();
    let skipped = outcomes.len() - restored;
    if !dry_run && restored > 0 {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "project.restored",
            "project",
            Some(project_id),
            Some(serde_json::json!({
                "as_of": as_of.to_rfc3339(),
                "folder_id": body.folder_id,
                "restored": restored,
                "skipped": skipped,
            })),
        )
        .await?;
    }
    Ok(serde_json::json!({
        "as_of": as_of.to_rfc3339(),
        "dry_run": dry_run,
        "restored": restored,
        "skipped": skipped,
        "items": outcomes,
    })
    .into())
}

/// Query of `GET /items/{item_id}/versions/compare`.
#[derive(Deserialize)]
pub struct CompareVersionsQuery {
    /// The older version to compare from.
    pub a: Uuid,
    /// The newer version to compare to.
    pub b: Uuid,
}

/// One side of a version comparison: the version, its references, its unresolved references and
/// its properties at the version's check-in time.
async fn compare_side(
    state: &AppState,
    org: Uuid,
    item_id: Uuid,
    file_id: Uuid,
    version_id: Uuid,
) -> Result<serde_json::Value, AppError> {
    let detail = pdm_db::get_version_detail(&state.pool, org, version_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("version {version_id}"))))?;
    if detail.file_id != file_id {
        return Err(AppError(PdmError::NotFound(format!(
            "version {version_id} is not a version of item {item_id}"
        ))));
    }
    let (references, references_total) =
        pdm_db::version_reference_page(&state.pool, org, version_id, true, 0, 1000).await?;
    let (unresolved, unresolved_total) =
        pdm_db::version_unresolved_page(&state.pool, org, version_id, 0, 1000).await?;
    let properties = pdm_db::properties_at(&state.pool, org, item_id, detail.committed_at).await?;
    let mut side = serde_json::to_value(&detail)
        .map_err(|e| AppError(PdmError::Internal(format!("version serialize: {e}"))))?;
    side["references"] = serde_json::json!(references);
    side["references_total"] = serde_json::json!(references_total);
    side["unresolved_references"] = serde_json::json!(unresolved);
    side["unresolved_references_total"] = serde_json::json!(unresolved_total);
    side["properties"] = serde_json::json!(properties);
    Ok(side)
}

/// GET /items/{item_id}/versions/compare?a={id}&b={id} — two versions of one item side by side:
/// their type, size, hash, author and note, the versions and files each uses, and the item's
/// properties at each version's check-in time. The properties are rebuilt from the audit log;
/// a property an import set without an audit row is not rewound, and the answer says so. 404 for
/// a version that is not one of the item's.
pub async fn compare_versions(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Query(q): Query<CompareVersionsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    if q.a == q.b {
        return Err(AppError(PdmError::BadRequest(
            "a and b must be two different versions".into(),
        )));
    }
    let file = pdm_db::get_file(&state.pool, item_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("item {item_id} has no file"))))?;
    let a = compare_side(&state, org, item_id, file.id, q.a).await?;
    let b = compare_side(&state, org, item_id, file.id, q.b).await?;
    Ok(serde_json::json!({
        "item_id": item_id,
        "a": a,
        "b": b,
        "properties_note": "Properties are rebuilt from the audit log at each version's check-in time. A property an import set without an audit row is not rewound.",
    }).into())
}

/// GET /items/{item_id}/properties
pub async fn get_properties(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    owned_item(&state, require_org(&authed), item_id).await?;
    let props = pdm_db::list_properties(&state.pool, item_id).await?;
    Ok(serde_json::json!({ "properties": props }).into())
}

/// PUT /items/{item_id}/properties/{key}. A change of the value or its type records
/// `item.property_set`. A write with the same value and type records nothing.
///
/// The `erp.*` keys belong to the ERP (issue #156 part 3): an integration token writes them
/// only, with the `erp.write` scope; a user token (which carries `full`) writes any key, as
/// before.
pub async fn set_property(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, key)): Path<(Uuid, String)>,
    Json(body): Json<SetPropertyReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    // An editor user, or an integration token with `erp.write` and no user behind it.
    let writer = erp_writeback::require_writer(&authed)?;
    if writer.is_none() && !key.starts_with("erp.") {
        return Err(AppError(PdmError::Forbidden(
            "an integration token writes erp.* properties only".into(),
        )));
    }
    let value_type = body.value_type.unwrap_or_else(|| "text".to_string());
    let prop = pdm_db::set_property(
        &state.pool,
        org,
        item_id,
        &key,
        &value_type,
        &body.value,
        writer,
    )
    .await?;
    Ok(serde_json::json!({ "property": prop }).into())
}

/// DELETE /items/{item_id}/properties/{key}: removes one property and answers
/// `{ property }`, the removed row. Records `item.property_deleted` with the key and the old
/// value. 404 when the item is not the organization's or has no such key.
///
/// An integration token deletes `erp.*` keys only, with the `erp.write` scope (issue #156
/// part 3); a user token deletes any key, as before.
pub async fn delete_property(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, key)): Path<(Uuid, String)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let writer = erp_writeback::require_writer(&authed)?;
    if writer.is_none() && !key.starts_with("erp.") {
        return Err(AppError(PdmError::Forbidden(
            "an integration token deletes erp.* properties only".into(),
        )));
    }
    owned_item(&state, org, item_id).await?;
    let prop = pdm_db::delete_property(&state.pool, org, item_id, &key, writer).await?;
    Ok(serde_json::json!({ "property": prop }).into())
}

/// GET /items/{item_id}/documents — the part's file list: the documents it owns and the shared
/// documents linked to it, each with the head version of its file. Any member who can open the
/// item can read it.
pub async fn list_item_documents(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let documents = pdm_db::list_part_documents(&state.pool, org, item_id).await?;
    Ok(serde_json::json!({ "documents": documents }).into())
}

/// The body of `POST /items/{item_id}/documents`. The bytes go up first (`PUT /blobs`); this
/// names them as a document the part owns.
#[derive(Deserialize)]
pub struct CreateDocumentReq {
    pub filename: String,
    pub sha256: String,
    pub mime_type: Option<String>,
    pub description: Option<String>,
}

/// POST /items/{item_id}/documents — a document the part owns (issue #83). Upload the bytes
/// first (`PUT /blobs`), then name them here: the document becomes an item stored under the
/// part, with its first version. It is hidden from the item lists, browsed from the part's file
/// list, and a release of the part pins its version.
pub async fn create_item_document(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<CreateDocumentReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    require_item_in_org(&state, org, item_id).await?;
    pdm_core::check_name("File", &body.filename)?;
    // The blob must exist and verify, as a check-in requires (routes.rs checkin).
    let blob = pdm_db::get_blob_by_sha(&state.pool, org, &body.sha256)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::IntegrityMismatch {
                expected: body.sha256.clone(),
                actual: "not_found".into(),
            })
        })?;
    state.store.verify_by_sha(&body.sha256).await.map_err(|e| {
        AppError(PdmError::IntegrityMismatch {
            expected: body.sha256.clone(),
            actual: e.to_string(),
        })
    })?;
    // The document gets its own part number, in the DOC category like every document.
    let prefixes = pdm_db::list_part_number_prefixes(&state.pool, org).await?;
    let prefix = pdm_core::prefix_for_category(&prefixes, "DOC");
    let seq = pdm_db::next_part_number(&state.pool, org, &prefix).await?;
    let part_number = pdm_core::generate_part_number(&prefix, seq);
    let mime = body
        .mime_type
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let description = body.description.clone().unwrap_or_default();
    let document = pdm_db::create_owned_document(
        &state.pool,
        org,
        item_id,
        user.id,
        &part_number,
        &description,
        "DOC",
        &body.filename,
        &mime,
        blob.id,
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.document_added",
        "item",
        Some(item_id),
        Some(serde_json::json!({
            "document_id": document.document_id,
            "part_number": document.part_number,
            "filename": document.filename,
        })),
    )
    .await?;
    Ok(serde_json::json!({ "document": document }).into())
}

/// The body of `POST /items/{item_id}/document-links`.
#[derive(Deserialize)]
pub struct LinkDocumentReq {
    pub document_id: Uuid,
    /// What the document is to the part: "datasheet", "drawing", … "document" when empty.
    pub role: Option<String>,
}

/// POST /items/{item_id}/document-links — link a shared document to the part (issue #83). The
/// document is an item kept in one managed place; the link names it by its id, so moving the
/// document keeps the link working. The document's where-used lists every part that links to
/// it. Editors and admins.
pub async fn link_item_document(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<LinkDocumentReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    require_item_in_org(&state, org, item_id).await?;
    let role = document_link_role(body.role.as_deref())?;
    pdm_db::link_document(&state.pool, org, item_id, body.document_id, &role, user.id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.document_linked",
        "item",
        Some(item_id),
        Some(serde_json::json!({
            "document_id": body.document_id,
            "role": role,
        })),
    )
    .await?;
    Ok(serde_json::json!({ "linked": true, "role": role }).into())
}

/// The role of a document link: trimmed, "document" when empty, at most 64 characters.
fn document_link_role(role: Option<&str>) -> Result<String, AppError> {
    let role = role.unwrap_or("").trim();
    if role.is_empty() {
        return Ok("document".to_string());
    }
    if role.chars().count() > 64 {
        return Err(AppError(PdmError::Validation(
            "the document role must be 64 characters or fewer".into(),
        )));
    }
    Ok(role.to_string())
}

/// DELETE /items/{item_id}/document-links/{document_id} — unlink a shared document from the
/// part (issue #83). The document stays where it is; the other parts' links are untouched.
pub async fn unlink_item_document(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, document_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    require_item_in_org(&state, org, item_id).await?;
    pdm_db::unlink_document(&state.pool, org, item_id, document_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.document_unlinked",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "document_id": document_id })),
    )
    .await?;
    Ok(serde_json::json!({ "unlinked": true }).into())
}

/// DELETE /items/{item_id}/documents/{document_id} — delete a document the part owns (issue
/// #83). Only the part that owns the document can delete it; a document another part links to
/// is unlinked, not deleted. An archived document the part owns is deleted like any other. A
/// live checkout of the document refuses the delete, as it does for any item.
pub async fn delete_item_document(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, document_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    require_item_in_org(&state, org, item_id).await?;
    let (part_number, filename) =
        pdm_db::owned_document_record(&state.pool, org, item_id, document_id)
            .await?
            .ok_or_else(|| {
                AppError(PdmError::NotFound(format!(
                    "document {document_id} of item {item_id}"
                )))
            })?;
    pdm_db::delete_item(&state.pool, org, document_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.document_deleted",
        "item",
        Some(item_id),
        Some(serde_json::json!({
            "document_id": document_id,
            "part_number": part_number,
            "filename": filename,
        })),
    )
    .await?;
    Ok(serde_json::json!({ "deleted": true }).into())
}

/// POST /items/{item_id}/release: release the newest version, or the version the caller names
/// when it is the one sent out for approval.
///
/// `kind` is "production" (the default) or "preliminary". A preliminary release takes the next P
/// label and does not mark the item released. A typed label must match its kind (400 with reason
/// `label_kind` otherwise). A production release may name an older version that has a
/// preliminary release. It releases that version, also when a newer version exists.
///
/// The answer has `required_properties`: the check of the version against the organization's
/// rules (see `release_properties`). A release made at once checks the values that it stored. A
/// pending request reports the values now. It is null when the version is gone. A production
/// release of a strict organization is refused with 409 `properties_missing` when a value is
/// missing.
pub async fn release(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<ReleaseReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let kind = release_kind(body.kind.as_deref())?;
    // A release that needs approval keeps the label and note as asked. No label (or an empty
    // one) means the next label at approval.
    let asked_label = body.label.clone().filter(|l| !l.trim().is_empty());
    if let Some(label) = &asked_label {
        let settings = pdm_db::get_revision_settings(&state.pool, org).await?;
        pdm_core::revision::check_typed_label_with_settings(&settings, kind, label).map_err(
            |message| {
                AppError(PdmError::BadRequestBecause {
                    reason: "label_kind",
                    message,
                })
            },
        )?;
    }
    let asked_note = body.note.clone();
    require_item_in_org(&state, org, item_id).await?;

    let file = pdm_db::get_file(&state.pool, item_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("file not found".into())))?;
    let head = pdm_db::get_head_version(&state.pool, file.id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("no versions".into())))?;
    // The version that this release makes a release of. It is the head, unless the caller names
    // an older version that is in the approval flow (see the doc comment above).
    let (target_id, target_seq) = match body.version_id.filter(|v| *v != head.id) {
        None => (head.id, head.seq),
        Some(asked) => {
            let versions = pdm_db::list_versions(&state.pool, file.id).await?;
            let Some(seen) = versions.iter().find(|v| v.id == asked) else {
                return Err(AppError(PdmError::NotFound(format!("version {asked}"))));
            };
            // A production release promotes the version that was sent out for approval. pdm-db
            // refuses it when a newer version already has a production release. So the route
            // does not check that.
            let revisions = pdm_db::list_revisions(&state.pool, item_id).await?;
            let promotes = kind == pdm_core::revision::ReleaseKind::Production
                && revisions
                    .iter()
                    .any(|r| r.version_id == asked && r.kind == "preliminary");
            if !promotes {
                // Release only the version the caller looked at.
                return Err(AppError(PdmError::Conflict(format!(
                    "v{} is not the newest version: v{} was checked in after it. \
                     Look at v{}, then release again.",
                    seen.seq, head.seq, head.seq
                ))));
            }
            (seen.id, seen.seq)
        }
    };

    let note = body.note.unwrap_or_default();

    // Optional per-release approval gate (org setting "require_approval_on_release").
    // When gated, release() only creates a pending approval request (item -> in_review);
    // the revision + WIP -> Released flip happen on `POST /approvals/{id}/decide` approve.
    let gated = pdm_db::org_setting_bool(&state.pool, org, crate::release_approval::KEY).await?;
    if gated {
        // A strict organization refuses a production release now, while the request is made.
        // The approval checks it again.
        if kind == pdm_core::revision::ReleaseKind::Production
            && pdm_db::org_setting_text(&state.pool, org, pdm_db::RELEASE_BOM_CHECK_KEY)
                .await?
                .as_deref()
                == Some("strict")
            && let Some((_, lines)) = pdm_db::version_bom(&state.pool, org, target_id).await?
            && let Some(message) = pdm_db::bom_release_refusal(
                &lines,
                pdm_db::org_setting_bool(&state.pool, org, pdm_db::RELEASE_BOM_SKIP_PURCHASED_KEY)
                    .await?,
            )
        {
            return Err(AppError(PdmError::conflict_because(
                "bom_unreleased",
                message,
            )));
        }
        let assignees = body.assignee_ids.clone().unwrap_or_default();
        let assignees = if assignees.is_empty() {
            pdm_db::list_users(&state.pool, org)
                .await?
                .into_iter()
                .filter(|u| u.active && matches!(u.role.as_str(), "admin" | "editor"))
                .map(|u| u.id)
                .collect()
        } else {
            assignees
        };
        // Approving the request releases this version with this label and note. The request
        // and the item's move into review are stored together or not at all.
        let ask = pdm_db::ReleaseAsk {
            version_id: target_id,
            label: asked_label.as_deref(),
            note: asked_note.as_deref(),
            kind,
        };
        let request = pdm_db::create_approval_request(
            &state.pool,
            org,
            item_id,
            Some(user.id),
            &assignees,
            Some(&ask),
        )
        .await?;
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "item.release_requested",
            "item",
            Some(item_id),
            Some(serde_json::json!({
                "assignees": assignees,
                "kind": kind.as_str(),
                "version_seq": target_seq,
            })),
        )
        .await?;
        pdm_db::enqueue_outbox(
            &state.pool,
            org,
            "approval.requested",
            &serde_json::json!({
                "request_id": request.id,
                "item_id": item_id,
                "requested_by": user.id,
                "assignees": assignees,
                "kind": kind.as_str(),
            }),
        )
        .await?;
        // The values now. Approving the request checks the values that it stores.
        let required_properties =
            crate::release_properties::check_for_answer(&state, org, target_id, None).await?;
        return Ok(serde_json::json!({
            "status": "pending_approval",
            "approval_request": request,
            "required_properties": required_properties,
        })
        .into());
    }

    // No label (or a blank one): the release takes the next label, picked under the item lock.
    let revision = pdm_db::release_revision(
        &state.pool,
        org,
        item_id,
        asked_label.as_deref(),
        target_id,
        Some(user.id),
        &note,
        "alpha",
        kind,
    )
    .await?;

    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.release",
        "item",
        Some(item_id),
        Some(serde_json::json!({
            "revision": revision.label,
            "version_seq": target_seq,
            "kind": kind.as_str(),
        })),
    )
    .await?;
    pdm_db::enqueue_outbox(
        &state.pool,
        org,
        "item.released",
        &serde_json::json!({
            "item_id": item_id,
            "revision": revision.label,
            "version_seq": target_seq,
            "user_id": user.id,
            "revision_id": revision.id,
            "kind": kind.as_str(),
        }),
    )
    .await?;

    // The BOM that the release wrote (issue #220): its counts and warnings over all its lines.
    // The release is stored, so a delete of the item before this read gives null, not a 404.
    let skip_purchased =
        pdm_db::org_setting_bool(&state.pool, org, pdm_db::RELEASE_BOM_SKIP_PURCHASED_KEY).await?;
    let bom = pdm_db::release_bom(&state.pool, org, revision.id)
        .await?
        .map(|(_, lines)| {
            serde_json::json!({
                "lines": lines.iter().filter(|l| l.counted).count(),
                "counts": pdm_core::bom_counts(&lines, skip_purchased),
                "warnings": pdm_core::bom_warnings(&lines, skip_purchased),
            })
        });
    // The check of the values that the release stored. The release is already made, so this only
    // reports them. A strict organization would have refused a missing value before this point.
    let required_properties = crate::release_properties::check_for_answer(
        &state,
        org,
        target_id,
        revision.snapshot.as_ref(),
    )
    .await?;
    Ok(serde_json::json!({
        "revision": revision,
        "bom": bom,
        "required_properties": required_properties,
    })
    .into())
}
