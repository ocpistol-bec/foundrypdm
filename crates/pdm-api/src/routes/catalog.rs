//! Projects, folders and items routes.

use super::common::*;
use super::files::lease_json;
use super::mfg::owned_item;

#[derive(Deserialize)]
pub struct CreateProjectReq {
    pub name: String,
    pub description: Option<String>,
    /// The project's external IDs, by system name. A retry with an ID that already names a
    /// project returns that project.
    #[serde(default)]
    pub external_ids: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Deserialize)]
pub struct UpdateProjectReq {
    pub name: String,
    pub description: Option<String>,
    pub image_data: Option<String>,
}

/// Body for `PUT /projects/{id}/main-assembly`. `item_id` of `null` clears the
/// project's main assembly.
#[derive(Deserialize)]
pub struct SetMainAssemblyReq {
    pub item_id: Option<Uuid>,
}

#[derive(Deserialize)]
pub struct CreateItemReq {
    pub part_number: Option<String>,
    pub description: Option<String>,
    pub classification: Option<String>,
    pub folder_id: Option<Uuid>,
}

#[derive(Deserialize)]
pub struct CreateFolderReq {
    pub name: String,
    pub parent_id: Option<Uuid>,
}

/// Pagination + server-side filters shared by `GET /items`, `GET
/// /projects/{id}/items` and `GET /search`.
#[derive(Deserialize)]
pub struct ListParams {
    pub page: Option<u32>,
    pub limit: Option<u32>,
    pub include_archived: Option<bool>,
    pub classification: Option<String>,
    pub state: Option<String>,
    pub kind: Option<String>,
    pub owner: Option<Uuid>,
    pub folder: Option<Uuid>,
    pub q: Option<String>,
    /// `true` = only items with a sheet-metal spec; `false` = only items
    /// without one; omitted = no sheet-metal filtering.
    pub sheet_metal: Option<bool>,
    pub sort: Option<String>,
    pub dir: Option<String>,
}

/// Item metadata update. `None` field = leave unchanged; `Some(null)` = clear.
#[derive(Deserialize)]
pub struct UpdateItemReq {
    pub description: Option<String>,
    /// The new part number (a rename). Omitted: unchanged. Trimmed; blank refused.
    pub part_number: Option<String>,
    pub folder_id: Option<Option<Uuid>>,
    pub owner_id: Option<Option<Uuid>>,
}

/// 404 unless the project is the caller's organization's and, when one is given, the folder is in
/// that project. The foreign keys alone accept any organization's ids.
pub(crate) async fn require_project_and_folder(
    state: &AppState,
    org: Uuid,
    project_id: Uuid,
    folder_id: Option<Uuid>,
) -> Result<(), AppError> {
    if pdm_db::get_project(&state.pool, project_id, org)
        .await?
        .is_none()
    {
        return Err(AppError(PdmError::NotFound(format!(
            "project {project_id}"
        ))));
    }
    if let Some(folder_id) = folder_id
        && !pdm_db::folder_in_project(&state.pool, folder_id, org, project_id).await?
    {
        return Err(AppError(PdmError::NotFound(format!(
            "folder {folder_id} in project {project_id}"
        ))));
    }
    Ok(())
}

/// 404 unless the item is the caller's organization's.
pub(crate) async fn require_item_in_org(
    state: &AppState,
    org: Uuid,
    item_id: Uuid,
) -> Result<(), AppError> {
    if pdm_db::get_item(&state.pool, item_id, org).await?.is_none() {
        return Err(AppError(PdmError::NotFound(format!("item {item_id}"))));
    }
    Ok(())
}

/// The external IDs of a request, normalized, in system order. A system named twice (once the
/// names are lowercased, so "CRM" and "crm" count as one) is refused, and so is a map of more
/// IDs than a project can hold.
fn normalize_external_ids(
    map: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<(String, String)>, AppError> {
    if map.len() > pdm_core::MAX_EXTERNAL_IDS_PER_PROJECT {
        return Err(AppError(PdmError::Validation(
            "a project can have at most 20 external IDs".to_string(),
        )));
    }
    let mut ids: Vec<(String, String)> = Vec::with_capacity(map.len());
    for (system, external_id) in map {
        let system = pdm_core::normalize_external_system(system)?;
        let external_id = pdm_core::normalize_external_id(external_id)?;
        if ids.iter().any(|(s, _)| *s == system) {
            return Err(AppError(PdmError::Validation(format!(
                "the system {system} is named twice"
            ))));
        }
        ids.push((system, external_id));
    }
    Ok(ids)
}

/// A project as the API sends it: the stored fields plus `external_ids`, the project's IDs by
/// system name (an empty object when it has none). `ids` may hold other projects' IDs too.
fn project_json(
    project: &pdm_core::Project,
    ids: &[pdm_core::ProjectExternalId],
) -> serde_json::Value {
    let mut value = serde_json::to_value(project).unwrap_or(serde_json::Value::Null);
    let external_ids: serde_json::Map<String, serde_json::Value> = ids
        .iter()
        .filter(|id| id.project_id == project.id)
        .map(|id| {
            (
                id.system.clone(),
                serde_json::Value::String(id.external_id.clone()),
            )
        })
        .collect();
    if let serde_json::Value::Object(fields) = &mut value {
        fields.insert(
            "external_ids".to_string(),
            serde_json::Value::Object(external_ids),
        );
    }
    value
}

/// GET /projects — archived projects are hidden unless `?include_archived=true`.
pub async fn list_projects(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<ListQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let projects =
        pdm_db::list_projects(&state.pool, org, include_archived_flag(q.include_archived)).await?;
    let mut by_project: std::collections::HashMap<Uuid, Vec<pdm_core::ProjectExternalId>> =
        std::collections::HashMap::new();
    for id in pdm_db::list_org_external_ids(&state.pool, org).await? {
        by_project.entry(id.project_id).or_default().push(id);
    }
    let no_ids: &[pdm_core::ProjectExternalId] = &[];
    let projects: Vec<serde_json::Value> = projects
        .iter()
        .map(|p| project_json(p, by_project.get(&p.id).map_or(no_ids, Vec::as_slice)))
        .collect();
    Ok(serde_json::json!({ "projects": projects }).into())
}

/// GET /projects/{project_id}: one project of the caller's organization, with its external IDs.
/// 404 for an unknown project or another organization's.
pub async fn get_project_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let project = pdm_db::get_project(&state.pool, project_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("project {project_id}"))))?;
    let ids = pdm_db::list_project_external_ids(&state.pool, org, project_id).await?;
    Ok(serde_json::json!({ "project": project_json(&project, &ids) }).into())
}

/// Query for `GET /projects/lookup`: the system and the ID that the system uses for the project.
#[derive(Deserialize)]
pub struct LookupProjectQuery {
    pub system: Option<String>,
    pub external_id: Option<String>,
}

/// GET /projects/lookup?system=&external_id= finds the project that an outside system knows by
/// its ID. 400 when either value is missing or blank, 404 when no project of the organization has
/// that ID.
pub async fn lookup_project(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<LookupProjectQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (Some(system), Some(external_id)) = (
        q.system.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        q.external_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) else {
        return Err(AppError(PdmError::BadRequest(
            "system and external_id are required".to_string(),
        )));
    };
    let system = pdm_core::normalize_external_system(system)?;
    let external_id = pdm_core::normalize_external_id(external_id)?;
    let project = pdm_db::find_project_by_external_id(&state.pool, org, &system, &external_id)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::NotFound(format!(
                "no project has the {system} ID {external_id}"
            )))
        })?;
    let ids = pdm_db::list_project_external_ids(&state.pool, org, project.id).await?;
    Ok(serde_json::json!({ "project": project_json(&project, &ids) }).into())
}

/// Body for `PUT /projects/{project_id}/external-ids/{system}`.
#[derive(Deserialize)]
pub struct SetExternalIdReq {
    pub external_id: String,
}

/// PUT /projects/{project_id}/external-ids/{system} sets the project's ID for an outside system,
/// replacing the ID it had for that system. Editor role. 409 when another project of the
/// organization already has the same system and ID.
pub async fn set_external_id(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((project_id, system)): Path<(Uuid, String)>,
    Json(body): Json<SetExternalIdReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let system = pdm_core::normalize_external_system(&system)?;
    let external_id = pdm_core::normalize_external_id(&body.external_id)?;
    let project = pdm_db::get_project(&state.pool, project_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("project {project_id}"))))?;
    let previous = pdm_db::set_project_external_id(
        &state.pool,
        org,
        project_id,
        &system,
        &external_id,
        Some(user.id),
    )
    .await?;
    if previous.as_deref() != Some(external_id.as_str()) {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "project.external_id_set",
            "project",
            Some(project_id),
            Some(serde_json::json!({
                "system": system,
                "external_id": external_id,
                "previous": previous,
            })),
        )
        .await?;
    }
    let ids = pdm_db::list_project_external_ids(&state.pool, org, project_id).await?;
    Ok(serde_json::json!({ "project": project_json(&project, &ids) }).into())
}

/// DELETE /projects/{project_id}/external-ids/{system} removes the project's ID for an outside
/// system. Editor role. 404 when the project has no ID for that system.
pub async fn remove_external_id(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((project_id, system)): Path<(Uuid, String)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let system = pdm_core::normalize_external_system(&system)?;
    let project = pdm_db::get_project(&state.pool, project_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("project {project_id}"))))?;
    let removed = pdm_db::remove_project_external_id(&state.pool, org, project_id, &system).await?;
    let Some(external_id) = removed else {
        return Err(AppError(PdmError::NotFound(format!(
            "this project has no {system} ID"
        ))));
    };
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "project.external_id_removed",
        "project",
        Some(project_id),
        Some(serde_json::json!({
            "system": system,
            "external_id": external_id,
        })),
    )
    .await?;
    let ids = pdm_db::list_project_external_ids(&state.pool, org, project_id).await?;
    Ok(serde_json::json!({ "project": project_json(&project, &ids) }).into())
}

/// GET /projects/item-counts: the item count of every project of the caller's
/// organization in one answer, archived items included:
/// `{"item_counts": {"<project id>": n}}`. A project with no items has 0.
pub async fn list_project_item_counts(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let counts: serde_json::Map<String, serde_json::Value> =
        pdm_db::project_item_counts(&state.pool, org)
            .await?
            .into_iter()
            .map(|(id, n)| (id.to_string(), serde_json::json!(n)))
            .collect();
    Ok(serde_json::json!({ "item_counts": counts }).into())
}

/// PATCH /projects/{project_id}/archive — soft-delete (archive) a project.
pub async fn archive_project(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let project = pdm_db::archive_project(&state.pool, org, project_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "project.archived",
        "project",
        Some(project_id),
        Some(serde_json::json!({ "name": project.name })),
    )
    .await?;
    Ok(serde_json::json!({ "project": project }).into())
}

/// PATCH /projects/{project_id}/unarchive — undo a soft-delete.
pub async fn unarchive_project(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let project = pdm_db::unarchive_project(&state.pool, org, project_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "project.unarchived",
        "project",
        Some(project_id),
        Some(serde_json::json!({ "name": project.name })),
    )
    .await?;
    Ok(serde_json::json!({ "project": project }).into())
}

/// DELETE /projects/{project_id} — hard-delete a project (cascades to items).
#[derive(Deserialize)]
pub struct FolderSyncLinkReq {
    pub folder_id: String,
}

pub async fn get_folder_sync(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_user(&authed)?;
    let org = require_org(&authed);
    pdm_db::get_project(&state.pool, project, org)
        .await?
        .ok_or_else(|| PdmError::NotFound("Project not found".into()))?;
    let settings = crate::onshape::OnshapeSettings::from_json(
        &pdm_db::get_onshape_settings(&state.pool, org).await?,
    );
    let row: Option<(String, String, String, bool, serde_json::Value)> = sqlx::query_as("SELECT folder_id, folder_name, status, cancel_requested, result FROM onshape_folder_sync WHERE project_id=$1 AND org_id=$2")
        .bind(project).bind(org).fetch_optional(&state.pool).await.map_err(PdmError::Db)?;
    Ok(serde_json::json!({"enabled": settings.folder_sync_enabled, "link": row.map(|(folder_id,folder_name,status,cancel_requested,result)| serde_json::json!({"folder_id":folder_id,"folder_name":folder_name,"status":status,"cancel_requested":cancel_requested,"result":result}))}).into())
}

pub async fn put_folder_sync(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project): Path<Uuid>,
    Json(body): Json<FolderSyncLinkReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    pdm_db::get_project(&state.pool, project, org)
        .await?
        .ok_or_else(|| PdmError::NotFound("Project not found".into()))?;
    let settings = crate::onshape::OnshapeSettings::from_json(
        &pdm_db::get_onshape_settings(&state.pool, org).await?,
    );
    if !settings.folder_sync_enabled {
        return Err(
            PdmError::BadRequest("Enable Onshape folder sync in Settings first".into()).into(),
        );
    }
    let folder = body.folder_id.trim();
    let name = crate::onshape::folder_name(&settings, folder).await?;
    let changed = sqlx::query("INSERT INTO onshape_folder_sync(project_id,org_id,folder_id,folder_name) VALUES($1,$2,$3,$4) ON CONFLICT(project_id) DO UPDATE SET folder_id=EXCLUDED.folder_id, folder_name=EXCLUDED.folder_name,status='idle',cancel_requested=false,result='{}'::jsonb,updated_at=now() WHERE onshape_folder_sync.status <> 'running'")
        .bind(project).bind(org).bind(folder).bind(&name).execute(&state.pool).await.map_err(PdmError::Db)?;
    if changed.rows_affected() == 0 {
        return Err(PdmError::BadRequest("Wait for the current sync to finish".into()).into());
    }
    Ok(serde_json::json!({"folder_id":folder,"folder_name":name}).into())
}

pub async fn start_folder_sync(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.id;
    let org = require_org(&authed);
    let settings = crate::onshape::OnshapeSettings::from_json(
        &pdm_db::get_onshape_settings(&state.pool, org).await?,
    );
    if !settings.folder_sync_enabled {
        return Err(PdmError::BadRequest("Onshape folder sync is disabled".into()).into());
    }
    let mut tx = state.pool.begin().await.map_err(PdmError::Db)?;
    let folder: Option<(String, String)> = sqlx::query_as(
        "UPDATE onshape_folder_sync SET status='running', cancel_requested=false, result='{}'::jsonb, updated_at=now()
         WHERE project_id=$1 AND org_id=$2 AND status <> 'running'
         RETURNING folder_id, folder_name",
    )
    .bind(project)
    .bind(org)
    .fetch_optional(&mut *tx)
    .await
    .map_err(PdmError::Db)?;
    let (folder, name) = folder.ok_or_else(|| {
        PdmError::BadRequest("Link a folder first, or wait for the current sync".into())
    })?;
    let job_id: Uuid = sqlx::query_scalar(
        "INSERT INTO jobs (org_id, kind, payload, status, attempts, max_attempts, progress_note)
         VALUES ($1, 'onshape.folder-sync', $2, 'running', 1, 1, 'Listing Onshape documents')
         RETURNING id",
    )
    .bind(org)
    .bind(serde_json::json!({"project_id": project, "name": name}))
    .fetch_one(&mut *tx)
    .await
    .map_err(PdmError::Db)?;
    tx.commit().await.map_err(PdmError::Db)?;

    tokio::spawn(async move {
        let outcome =
            crate::onshape::sync_folder(&state, org, user, project, &folder, job_id).await;
        let (status, result, note, error) = match outcome {
            // An ended sync stops between documents; what was imported stands.
            Ok(summary) if summary.ended => (
                "cancelled",
                serde_json::json!(summary),
                "Ended".to_string(),
                String::new(),
            ),
            Ok(summary) => (
                if summary.error.is_some() {
                    "failed"
                } else {
                    "completed"
                },
                serde_json::json!(summary),
                format!(
                    "Imported or updated {} from {} documents · {} conflicts · {} errors",
                    summary.imported,
                    summary.documents,
                    summary.conflicts.len(),
                    summary.errors.len(),
                ),
                summary.error.unwrap_or_default(),
            ),
            Err(e) => (
                "failed",
                serde_json::json!({"error": e.to_string()}),
                String::new(),
                e.to_string(),
            ),
        };
        if let Err(e) = sqlx::query(
            "WITH updated_link AS (
                 UPDATE onshape_folder_sync SET status=$1, cancel_requested=false, result=$2, updated_at=now()
                 WHERE project_id=$3 AND org_id=$4
             )
             UPDATE jobs SET status=CASE WHEN $1='completed' THEN 'done'
                                         WHEN $1='cancelled' THEN 'cancelled' ELSE 'failed' END,
                 cancel_requested=false,
                 progress=CASE WHEN $1='completed' THEN 100 WHEN $1='cancelled' THEN NULL ELSE progress END,
                 progress_note=CASE WHEN $5 <> '' THEN $5 ELSE progress_note END,
                 last_error=$6, updated_at=now()
             WHERE id=$7",
        )
        .bind(status)
        .bind(result)
        .bind(project)
        .bind(org)
        .bind(note)
        .bind(error)
        .bind(job_id)
        .execute(&state.pool)
        .await
        {
            tracing::error!(%job_id, "Onshape sync status: {e}");
        }
    });
    Ok(serde_json::json!({"status":"running", "job_id":job_id}).into())
}

/// POST /projects/{project_id}/onshape-folder/sync/end — end a running folder
/// sync. The sync stops between documents; what is imported so far stands.
pub async fn end_folder_sync(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let n = sqlx::query("UPDATE onshape_folder_sync SET cancel_requested=true,updated_at=now() WHERE project_id=$1 AND org_id=$2 AND status='running' AND cancel_requested=false")
        .bind(project).bind(org).execute(&state.pool).await.map_err(PdmError::Db)?
        .rows_affected();
    if n > 0 {
        // The sync's job shows that it is ending, as an End from the job list does.
        sqlx::query("UPDATE jobs SET cancel_requested=true, progress_note='Ending…', updated_at=now() WHERE org_id=$1 AND kind='onshape.folder-sync' AND status='running' AND payload->>'project_id'=$2::text")
            .bind(org).bind(project).execute(&state.pool).await.map_err(PdmError::Db)?;
    }
    if n == 0 {
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM onshape_folder_sync WHERE project_id=$1 AND org_id=$2",
        )
        .bind(project)
        .bind(org)
        .fetch_optional(&state.pool)
        .await
        .map_err(PdmError::Db)?;
        return Err(match status {
            None => PdmError::NotFound("No Onshape folder is linked".into()).into(),
            Some(s) => PdmError::Conflict(format!(
                "the sync is {s} — only a running sync can be ended"
            ))
            .into(),
        });
    }
    Ok(serde_json::json!({"status":"ending"}).into())
}

/// DELETE /projects/{project_id} — hard-delete a project (cascades to items).
pub async fn delete_project(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, state.hard_delete_role)?.clone();
    let project = pdm_db::delete_project(&state.pool, org, project_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "project.deleted",
        "project",
        Some(project_id),
        Some(serde_json::json!({ "name": project.name })),
    )
    .await?;
    Ok(serde_json::json!({ "ok": true, "project_id": project_id }).into())
}

/// GET /projects/{project_id}/cover — the project's cover image.
///
/// Separate from `GET /projects` so the project list stays a list of names. A stored
/// image that is still large, or not a JPEG, is fitted to the card once and saved back.
pub async fn download_project_cover(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let stored = pdm_db::project_image_data(&state.pool, org, project_id).await?;
    let Some(stored) = stored else {
        return Err(AppError(PdmError::NotFound(format!(
            "project {project_id}"
        ))));
    };
    let Some(mut data) = stored.filter(|s| !s.is_empty()) else {
        return Err(AppError(PdmError::NotFound(
            "this project has no cover image".into(),
        )));
    };
    if crate::project_image::should_refit(&data) {
        match crate::project_image::fit_project_image(&data) {
            Ok(fitted) => {
                if fitted != data {
                    if let Err(e) =
                        pdm_db::set_project_image(&state.pool, org, project_id, &fitted).await
                    {
                        tracing::warn!("could not store the fitted cover for {project_id}: {e}");
                    }
                    data = fitted;
                }
            }
            Err(e) => {
                tracing::warn!("could not fit the stored cover for {project_id}: {e}");
            }
        }
    }
    let (mime, bytes) = crate::project_image::decode_stored_cover(&data)?;
    crate::project_image::cover_response(&headers, mime, bytes)
}

/// PATCH /projects/{project_id} — rename, description, cover image.
/// A cover is fitted to the project card before it is stored.
pub async fn update_project(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Json(body): Json<UpdateProjectReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    // Only a new name is checked, so a project with an old name that breaks a rule can still be saved.
    let current = pdm_db::get_project(&state.pool, project_id, org).await?;
    if current.as_ref().is_none_or(|p| p.name != body.name) {
        pdm_core::check_name("Project", &body.name)?;
    }
    let desc = body.description.unwrap_or_default();
    let image = match body.image_data.as_deref() {
        None => None,
        Some("") => Some(String::new()),
        Some(raw) => Some(crate::project_image::fit_project_image(raw)?),
    };
    let project = pdm_db::update_project(
        &state.pool,
        org,
        project_id,
        &body.name,
        &desc,
        image.as_deref(),
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "project.updated",
        "project",
        Some(project_id),
        Some(serde_json::json!({ "name": project.name })),
    )
    .await?;
    let ids = pdm_db::list_project_external_ids(&state.pool, org, project_id).await?;
    Ok(serde_json::json!({ "project": project_json(&project, &ids) }).into())
}

/// PUT /projects/{project_id}/main-assembly — designate (or clear, with a
/// `null` item) the project's main assembly: the root item the BOM is built off
/// and the source of the project's cover image.
pub async fn set_main_assembly(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Json(body): Json<SetMainAssemblyReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let project = pdm_db::set_main_assembly(&state.pool, org, project_id, body.item_id).await?;
    let action = if body.item_id.is_some() {
        "project.main_assembly_set"
    } else {
        "project.main_assembly_cleared"
    };
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        action,
        "project",
        Some(project_id),
        Some(serde_json::json!({
            "project": project.name,
            "item_id": body.item_id,
        })),
    )
    .await?;
    let ids = pdm_db::list_project_external_ids(&state.pool, org, project_id).await?;
    Ok(serde_json::json!({ "project": project_json(&project, &ids) }).into())
}

/// POST /projects creates a project. With `external_ids`, a retry with an ID that already names a
/// project returns that project with `created: false` and changes nothing. Editor role.
pub async fn create_project(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateProjectReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    pdm_core::check_name("Project", &body.name)?;
    let desc = body.description.unwrap_or_default();
    let ids = match &body.external_ids {
        Some(map) if !map.is_empty() => normalize_external_ids(map)?,
        _ => Vec::new(),
    };
    let (project, created) = if ids.is_empty() {
        (
            pdm_db::create_project(&state.pool, org, &body.name, &desc).await?,
            true,
        )
    } else {
        pdm_db::create_project_with_external_ids(
            &state.pool,
            org,
            &body.name,
            &desc,
            &ids,
            Some(user.id),
        )
        .await?
    };
    if created {
        let detail_ids: serde_json::Map<String, serde_json::Value> = ids
            .iter()
            .map(|(system, id)| (system.clone(), serde_json::Value::String(id.clone())))
            .collect();
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "project.created",
            "project",
            Some(project.id),
            Some(serde_json::json!({
                "name": project.name,
                "external_ids": detail_ids,
            })),
        )
        .await?;
    }
    let project_ids = pdm_db::list_project_external_ids(&state.pool, org, project.id).await?;
    Ok(serde_json::json!({
        "project": project_json(&project, &project_ids),
        "created": created,
    })
    .into())
}

/// Query for `GET /projects/{project_id}/jobs`.
#[derive(Deserialize)]
pub struct ProjectJobsQuery {
    pub limit: Option<i64>,
}

/// GET /projects/{project_id}/releases lists the latest released revision of each item of the
/// project. `?include_archived=true` adds archived items. 404 for another organization's project.
pub async fn list_project_releases_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Query(q): Query<ListQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    if pdm_db::get_project(&state.pool, project_id, org)
        .await?
        .is_none()
    {
        return Err(AppError(PdmError::NotFound(format!(
            "project {project_id}"
        ))));
    }
    let rows = pdm_db::list_project_releases(
        &state.pool,
        org,
        project_id,
        include_archived_flag(q.include_archived),
    )
    .await?;
    let releases: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "item": {
                    "id": r.item_id,
                    "part_number": r.part_number,
                    "description": r.description,
                    "lifecycle_state": r.lifecycle_state,
                    "archived_at": r.archived_at,
                },
                "revision": {
                    "id": r.revision_id,
                    "label": r.label,
                    "released_at": r.released_at,
                    "release_note": r.release_note,
                    "released_by": r.released_by,
                    "released_by_name": r.released_by_name,
                },
                "version": {
                    "id": r.version_id,
                    "seq": r.version_seq,
                    "version": r.version,
                    "revision": r.revision,
                },
                "file": {
                    "filename": r.filename,
                    "mime_type": r.mime_type,
                    "size_bytes": r.size_bytes,
                    "sha256": r.sha256,
                },
                "download_url": format!("/versions/{}/blob", r.version_id),
            })
        })
        .collect();
    Ok(serde_json::json!({ "releases": releases }).into())
}

/// GET /projects/{project_id}/jobs lists the production jobs, print jobs and laser nests of the
/// project, newest first across kinds. `?limit=` caps each kind (default 200, clamped to 1 to
/// 200). `counts` holds the number of jobs per kind and status. 404 for another organization's
/// project.
pub async fn list_project_jobs_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Query(q): Query<ProjectJobsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let limit = q.limit.unwrap_or(200).clamp(1, 200);
    if pdm_db::get_project(&state.pool, project_id, org)
        .await?
        .is_none()
    {
        return Err(AppError(PdmError::NotFound(format!(
            "project {project_id}"
        ))));
    }
    let mut jobs = pdm_db::list_project_jobs(&state.pool, org, project_id, limit).await?;
    jobs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let mut counts: serde_json::Map<String, serde_json::Value> =
        ["production_job", "print_job", "laser_nest"]
            .iter()
            .map(|kind| (kind.to_string(), serde_json::json!({})))
            .collect();
    for (kind, status, n) in pdm_db::count_project_jobs(&state.pool, org, project_id).await? {
        let by_kind = counts.entry(kind).or_insert_with(|| serde_json::json!({}));
        if let serde_json::Value::Object(by_status) = by_kind {
            by_status.insert(status, serde_json::json!(n));
        }
    }
    Ok(serde_json::json!({ "jobs": jobs, "counts": counts, "limit": limit }).into())
}

/// POST /projects/{project_id}/items
pub async fn create_item(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Json(body): Json<CreateItemReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    // Without this, a missing project id was a 500, and another organization's project id made an
    // item in this organization pointing at it.
    require_project_and_folder(&state, org, project_id, body.folder_id).await?;
    let classification = body.classification.unwrap_or_else(|| "BE".to_string());

    // Resolve the configured part-number prefix for this category. If the org
    // hasn't defined one, fall back to the classification itself (backward
    // compatible with pre-config items like "BE", "ASM", "MFG").
    let prefixes = pdm_db::list_part_number_prefixes(&state.pool, org).await?;
    let prefix = pdm_core::prefix_for_category(&prefixes, &classification);

    let part_number = if let Some(pn) = &body.part_number {
        pn.clone()
    } else {
        let seq = pdm_db::next_part_number(&state.pool, org, &prefix).await?;
        pdm_core::generate_part_number(&prefix, seq)
    };

    let desc = body.description.unwrap_or_default();
    let item = pdm_db::create_item(
        &state.pool,
        org,
        project_id,
        body.folder_id,
        &part_number,
        &desc,
        &classification,
        Some(user.id),
    )
    .await?;

    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.created",
        "item",
        Some(item.id),
        Some(serde_json::json!({ "part_number": item.part_number })),
    )
    .await?;

    Ok(serde_json::json!({ "item": item }).into())
}

/// GET /paths/problems: the projects, folders and items of the caller's organization that have no
/// name key (see migration 0051), with the reason. Admin only. An admin renames each one.
pub async fn list_name_problems(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let rows = pdm_db::list_name_problems(&state.pool, org).await?;
    let projects: Vec<serde_json::Value> = rows
        .projects
        .iter()
        .map(|p| {
            let reason = pdm_core::name_problem(&p.name).unwrap_or(CASE_CLASH_REASON);
            serde_json::json!({ "id": p.id, "name": p.name, "reason": reason })
        })
        .collect();
    let folders: Vec<serde_json::Value> = rows
        .folders
        .iter()
        .map(|f| {
            let reason = pdm_core::name_problem(&f.name).unwrap_or(CASE_CLASH_REASON);
            serde_json::json!({
                "id": f.id,
                "name": f.name,
                "project_id": f.project_id,
                "parent_id": f.parent_id,
                "reason": reason,
            })
        })
        .collect();
    let items: Vec<serde_json::Value> = rows
        .items
        .iter()
        .map(|i| {
            let file_name = i.file_name.as_deref().unwrap_or("");
            let reason = if let Some(problem) = pdm_core::name_problem(file_name) {
                problem
            } else if i.folder_beside {
                "A folder with this name is beside it."
            } else {
                CASE_CLASH_REASON
            };
            serde_json::json!({
                "id": i.id,
                "file_name": i.file_name,
                "project_id": i.project_id,
                "folder_id": i.folder_id,
                "reason": reason,
            })
        })
        .collect();
    Ok(serde_json::json!({ "projects": projects, "folders": folders, "items": items }).into())
}

/// The reason for a name with no key that is a good name: another name in the same place differs
/// only by case.
const CASE_CLASH_REASON: &str = "Another name in this place differs only by case.";

/// GET /projects/{project_id}/folders
pub async fn list_folders(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let folders = pdm_db::list_folders(&state.pool, org, project_id).await?;
    Ok(serde_json::json!({ "folders": folders }).into())
}

/// POST /projects/{project_id}/folders
pub async fn create_folder(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Json(body): Json<CreateFolderReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    pdm_core::check_name("Folder", &body.name)?;
    require_project_and_folder(&state, org, project_id, body.parent_id).await?;
    let folder =
        pdm_db::create_folder(&state.pool, org, project_id, body.parent_id, &body.name).await?;

    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "folder.created",
        "folder",
        Some(folder.id),
        Some(serde_json::json!({ "name": folder.name })),
    )
    .await?;

    Ok(serde_json::json!({ "folder": folder }).into())
}

/// GET /items/{item_id}
pub async fn get_item(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    Ok(Json(item_answer(&state, org, item_id).await?))
}

/// The answer of `GET /items/{item_id}`: the item, its path (or null), its file, its lock, its
/// versions and the head version. `GET /items/by-path` adds to it, so both share this code.
async fn item_answer(
    state: &AppState,
    org: Uuid,
    item_id: Uuid,
) -> Result<serde_json::Value, AppError> {
    let item = pdm_db::get_item_summary(&state.pool, item_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("item {item_id}"))))?;
    let path = pdm_db::item_path(&state.pool, org, item_id).await?;
    let file = pdm_db::get_file(&state.pool, item_id).await?;
    let lock = pdm_db::get_lock(&state.pool, item_id).await?;
    // The live lease with its holder, or null. Staff of any role see it.
    let lease = pdm_db::get_lease_holder(&state.pool, item_id)
        .await?
        .as_ref()
        .map(lease_json);
    let versions = match &file {
        Some(f) => pdm_db::list_version_details(&state.pool, f.id).await?,
        None => vec![],
    };
    let head_version = versions.first().cloned();

    Ok(serde_json::json!({
        "item": item,
        "path": path,
        "file": file,
        "lock": lock,
        "lease": lease,
        "versions": versions,
        "head_version": head_version,
    }))
}

/// GET /projects/{project_id}/items — paginated, server-side filtered item
/// list for a project. Archvied items are hidden unless `?include_archived=true`.
pub async fn list_items(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Query(q): Query<ListParams>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (page, limit) = pdm_db::pagination(q.page, q.limit);
    let p = pdm_db::list_items_paginated(
        &state.pool,
        org,
        Some(project_id),
        include_archived_flag(q.include_archived),
        q.classification.as_deref(),
        q.state.as_deref(),
        q.kind.as_deref(),
        q.owner,
        q.folder,
        q.q.as_deref(),
        q.sheet_metal,
        q.sort.as_deref(),
        q.dir.as_deref(),
        &pdm_db::SearchFilters::default(),
        page,
        limit,
    )
    .await?;
    Ok(serde_json::json!({
        "items": p.items,
        "page": p.page,
        "limit": p.limit,
        "total": p.total,
        "has_more": p.has_more,
    })
    .into())
}

/// GET /items — org-wide item list with the same pagination and filters as
/// `GET /projects/{id}/items`, replacing the per-project fan-out.
pub async fn list_items_org(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<ListParams>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (page, limit) = pdm_db::pagination(q.page, q.limit);
    let p = pdm_db::list_items_paginated(
        &state.pool,
        org,
        None,
        include_archived_flag(q.include_archived),
        q.classification.as_deref(),
        q.state.as_deref(),
        q.kind.as_deref(),
        q.owner,
        q.folder,
        q.q.as_deref(),
        q.sheet_metal,
        q.sort.as_deref(),
        q.dir.as_deref(),
        &pdm_db::SearchFilters::default(),
        page,
        limit,
    )
    .await?;
    Ok(serde_json::json!({
        "items": p.items,
        "page": p.page,
        "limit": p.limit,
        "total": p.total,
        "has_more": p.has_more,
    })
    .into())
}

#[derive(Deserialize)]
pub struct ItemLookupQuery {
    pub ids: String,
}

/// The most ids one `GET /items/lookup` takes (about 3.7 KB of query string).
const ITEM_LOOKUP_MAX: usize = 100;

/// GET /items/lookup?ids=id1,id2,…: the summaries of up to 100 items of the
/// caller's organization by id, archived items included, so a page that shows
/// items from several lists can name them without paging the item list. Ids that
/// name no item of this organization are left out of the answer.
pub async fn lookup_items(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<ItemLookupQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let mut ids: Vec<Uuid> = q
        .ids
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .map_err(|_| {
            AppError(PdmError::BadRequest(
                "ids must be comma-separated UUIDs".into(),
            ))
        })?;
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > ITEM_LOOKUP_MAX {
        return Err(AppError(PdmError::BadRequest(format!(
            "ask for at most {ITEM_LOOKUP_MAX} ids at a time"
        ))));
    }
    let items = pdm_db::items_by_ids(&state.pool, org, &ids).await?;
    Ok(serde_json::json!({ "items": items }).into())
}

/// GET /items/by-path?path=Project/folder/file
#[derive(Deserialize)]
pub struct ByPathQuery {
    pub path: String,
}

/// POST /items/by-path
#[derive(Deserialize)]
pub struct AddByPathReq {
    /// `Project/folder/.../file`. Missing folders are made. The project must exist.
    pub path: String,
    /// Without one, the server numbers the item as `POST /projects/{id}/items` does.
    pub part_number: Option<String>,
    pub description: Option<String>,
    pub classification: Option<String>,
    pub mime_type: Option<String>,
}

/// GET /items/paths?offset=0&limit=500
#[derive(Deserialize)]
pub struct ItemPathsQuery {
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}

/// The item's answer for a path: the `GET /items/{id}` answer, with its `path`, plus `head_blob`
/// (the head version's SHA-256 and size, or null when the item has no version).
async fn item_with_blob(
    state: &AppState,
    org: Uuid,
    item_id: Uuid,
) -> Result<Json<serde_json::Value>, AppError> {
    let mut body = item_answer(state, org, item_id).await?;
    let head_blob = body["head_version"]
        .as_object()
        .map(|v| serde_json::json!({ "sha256": v["sha256"], "size_bytes": v["size_bytes"] }));
    body["head_blob"] = serde_json::json!(head_blob);
    Ok(Json(body))
}

/// GET /items/by-path?path=Project/folder/file: the item at a project path. Names compare without
/// case, and the answer's `path` has them as stored. 404 `no_project` when no project has the
/// first name, and 404 `no_item` when a folder or the item is missing.
pub async fn find_item_by_path(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<ByPathQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    require_user(&authed)?;
    let parts = pdm_core::split_project_path(&q.path)?;
    match pdm_db::resolve_project_path(&state.pool, org, &parts).await? {
        None => Err(AppError(PdmError::not_found_because(
            "no_project",
            format!("project {:?}", parts.project),
        ))),
        Some(r) => match r.item_id {
            Some(item_id) => item_with_blob(&state, org, item_id).await,
            None => Err(AppError(PdmError::not_found_because(
                "no_item",
                format!("no item at {:?}", q.path),
            ))),
        },
    }
}

/// POST /items/by-path: a new item at a project path (editor or above). Missing folders are made,
/// and the item gets no version yet. The path is checked free before a part number is taken, so
/// a refused add uses no number. The add itself is one transaction (`pdm_db::add_item_at_path`).
/// The number and the category follow `create_item`.
pub async fn add_item_by_path(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<AddByPathReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let parts = pdm_core::split_project_path(&body.path)?;
    match pdm_db::resolve_project_path(&state.pool, org, &parts).await? {
        None => {
            return Err(AppError(PdmError::not_found_because(
                "no_project",
                format!("project {:?}", parts.project),
            )));
        }
        Some(r) if r.item_id.is_some() => {
            return Err(AppError(PdmError::conflict_because(
                "path_taken",
                format!("{} is already in the PDM", body.path),
            )));
        }
        Some(_) => {}
    }

    let classification = body.classification.unwrap_or_else(|| "BE".to_string());
    let part_number = match body.part_number {
        Some(pn) => pn,
        None => {
            let prefixes = pdm_db::list_part_number_prefixes(&state.pool, org).await?;
            let prefix = pdm_core::prefix_for_category(&prefixes, &classification);
            let seq = pdm_db::next_part_number(&state.pool, org, &prefix).await?;
            pdm_core::generate_part_number(&prefix, seq)
        }
    };
    let mime = body
        .mime_type
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let item = pdm_db::add_item_at_path(
        &state.pool,
        org,
        user.id,
        &body.path,
        &parts,
        &part_number,
        &body.description.unwrap_or_default(),
        &classification,
        &mime,
    )
    .await?;

    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.created",
        "item",
        Some(item.id),
        Some(serde_json::json!({ "part_number": item.part_number, "path": body.path })),
    )
    .await?;

    item_with_blob(&state, org, item.id).await
}

/// GET /items/paths?offset=0&limit=500: the items of the caller's organization that have a path,
/// sorted by path. Each row has the head version (the same object as `head_version` in
/// `GET /items/{id}`, or null) and the live lease (or null). `limit` is 1 to 2000.
pub async fn list_item_paths(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<ItemPathsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    require_user(&authed)?;
    let offset = q.offset.unwrap_or(0).max(0);
    let limit = q.limit.unwrap_or(500).clamp(1, 2000);
    let (rows, total) = pdm_db::item_paths_page(&state.pool, org, offset, limit).await?;
    let item_ids: Vec<Uuid> = rows.iter().map(|r| r.item_id).collect();
    let heads = pdm_db::head_version_details(&state.pool, &item_ids).await?;
    let leases = pdm_db::path_leases(&state.pool, &item_ids).await?;
    let items: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| {
            let head = heads.iter().find(|h| h.item_id == row.item_id).map(|h| &h.version);
            let lock = leases.iter().find(|l| l.item_id == row.item_id).map(|l| {
                serde_json::json!({
                    "user_id": l.user_id,
                    "display_name": l.display_name,
                    "email": l.email,
                    "workstation": l.workstation,
                    "acquired_at": l.acquired_at,
                    "lease_expires_at": l.lease_expires_at,
                })
            });
            serde_json::json!({ "item_id": row.item_id, "path": row.path, "head": head, "lock": lock })
        })
        .collect();
    Ok(Json(
        serde_json::json!({ "items": items, "total": total, "offset": offset, "limit": limit }),
    ))
}

/// PATCH /items/{item_id}/archive — soft-delete (archive) an item.
pub async fn archive_item(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let item = pdm_db::archive_item(&state.pool, org, item_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.archived",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "part_number": item.part_number })),
    )
    .await?;
    Ok(serde_json::json!({ "item": item }).into())
}

/// PATCH /items/{item_id}/unarchive — undo a soft-delete.
pub async fn unarchive_item(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let item = pdm_db::unarchive_item(&state.pool, org, item_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.unarchived",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "part_number": item.part_number })),
    )
    .await?;
    Ok(serde_json::json!({ "item": item }).into())
}

/// DELETE /items/{item_id} — hard-delete an item (409 when it holds a live lock).
pub async fn delete_item(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, state.hard_delete_role)?.clone();
    let item = pdm_db::delete_item(&state.pool, org, item_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.deleted",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "part_number": item.part_number })),
    )
    .await?;
    Ok(serde_json::json!({ "ok": true, "item_id": item_id }).into())
}

/// PUT /items/{item_id} — update mutable metadata (description, part number, folder, owner).
///
/// Editors and admins only: the route had no role check, which went unnoticed while its SQL
/// failed every change; once it works, viewers must not move or reassign items.
///
/// A `part_number` renames the item (issue #184). References point at versions, not at the part
/// number, so a rename keeps them intact; the audit row carries the old and the new number.
pub async fn update_item(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<UpdateItemReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_role(&authed, "editor")?.clone();
    let desc = body.description.as_deref();
    let part_number = body.part_number.as_deref().map(str::trim);
    if matches!(part_number, Some("")) {
        return Err(AppError(PdmError::Validation(
            "the part number cannot be empty".into(),
        )));
    }
    // The route reads the item first: the audit row carries the number it replaces.
    let before = owned_item(&state, org, item_id).await?;
    let item = pdm_db::update_item(
        &state.pool,
        item_id,
        org,
        desc,
        part_number,
        body.folder_id,
        body.owner_id,
    )
    .await?;

    let mut detail = serde_json::json!({
        "description": desc,
        "folder_id": body.folder_id,
        "owner_id": body.owner_id,
    });
    if let Some(pn) = part_number {
        detail["part_number"] = serde_json::json!(pn);
        detail["previous_part_number"] = serde_json::json!(before.part_number);
    }
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.updated",
        "item",
        Some(item_id),
        Some(detail),
    )
    .await?;

    Ok(serde_json::json!({ "item": item }).into())
}

/// GET /projects/{project_id}/members: the outside accounts that may see a project (admin).
pub async fn list_project_members_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let members = pdm_db::list_project_members(&state.pool, org, project_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("project {project_id}"))))?;
    Ok(Json(serde_json::json!({ "members": members })))
}

/// PUT /projects/{project_id}/members/{user_id}: let an outside account see a project (admin).
pub async fn add_project_member_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((project_id, user_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let added = pdm_db::add_project_member(&state.pool, org, project_id, user_id, admin.id).await?;
    if added {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(admin.id),
            "",
            "project.member_added",
            "project",
            Some(project_id),
            Some(serde_json::json!({ "user_id": user_id })),
        )
        .await?;
    }
    Ok(Json(serde_json::json!({ "added": added })))
}

/// DELETE /projects/{project_id}/members/{user_id}: stop an outside account seeing a project
/// (admin). The change applies to the account's next request.
pub async fn remove_project_member_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((project_id, user_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let removed = pdm_db::remove_project_member(&state.pool, org, project_id, user_id).await?;
    if removed {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(admin.id),
            "",
            "project.member_removed",
            "project",
            Some(project_id),
            Some(serde_json::json!({ "user_id": user_id })),
        )
        .await?;
    }
    Ok(Json(serde_json::json!({ "removed": removed })))
}
