//! Manufacturing registry and execution routes.

use super::common::*;

#[derive(Deserialize)]
pub struct CreateMachineReq {
    pub name: String,
    pub kind: Option<String>,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub controller: Option<String>,
    pub capabilities: Option<serde_json::Value>,
    pub work_envelope: Option<serde_json::Value>,
    pub axes: Option<Vec<String>>,
    pub materials: Option<Vec<String>>,
    pub maintenance_status: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateToolReq {
    pub name: String,
    pub kind: Option<String>,
    pub description: Option<String>,
    pub vendor: Option<String>,
    pub part_number: Option<String>,
    pub link: Option<String>,
    pub units: Option<String>,
    pub rotation: Option<String>,
    pub flutes: Option<i32>,
    pub tool_material: Option<String>,
    pub tool_number: Option<i32>,
    pub dimensions: Option<serde_json::Value>,
    pub cutting_params: Option<serde_json::Value>,
    pub material_compatibility: Option<Vec<String>>,
    pub inventory: Option<i32>,
    pub tool_life: Option<serde_json::Value>,
}

/// `PUT /tools/{id}` — every field optional; absent fields keep their value.
#[derive(Deserialize)]
pub struct UpdateToolReq {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub description: Option<String>,
    pub vendor: Option<String>,
    pub part_number: Option<String>,
    pub link: Option<String>,
    pub units: Option<String>,
    pub rotation: Option<String>,
    pub flutes: Option<i32>,
    pub tool_material: Option<String>,
    pub tool_number: Option<i32>,
    pub dimensions: Option<serde_json::Value>,
    pub cutting_params: Option<serde_json::Value>,
    pub material_compatibility: Option<Vec<String>>,
    pub inventory: Option<i32>,
    pub tool_life: Option<serde_json::Value>,
}

/// Speed + feedrate values for one cutting-data set (per material/finish).
#[derive(Deserialize)]
pub struct CuttingDataReq {
    pub label: Option<String>,
    pub material: Option<String>,
    pub finish: Option<String>,
    pub spindle_speed: Option<f64>,
    pub surface_speed: Option<f64>,
    pub ramp_spindle_speed: Option<f64>,
    pub cutting_feedrate: Option<f64>,
    pub feed_per_tooth: Option<f64>,
    pub lead_in_feedrate: Option<f64>,
    pub lead_out_feedrate: Option<f64>,
    pub transition_feedrate: Option<f64>,
    pub ramp_feedrate: Option<f64>,
    pub ramp_angle: Option<f64>,
    pub plunge_feedrate: Option<f64>,
    pub plunge_feed_per_rev: Option<f64>,
}

/// `POST /tools/{id}/documents` — the blob was already uploaded via PUT /blobs.
#[derive(Deserialize)]
pub struct AddToolDocumentReq {
    pub filename: String,
    pub blob_id: Uuid,
    pub content_type: Option<String>,
}

#[derive(Deserialize)]
pub struct CreatePostProcessorReq {
    pub name: String,
    pub version: Option<String>,
    pub dialect: Option<String>,
    pub machine_kind: Option<String>,
}

/// GET /machines — the org's machine registry.
pub async fn list_machines(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let machines = pdm_db::list_machines(&state.pool, org).await?;
    Ok(serde_json::json!({ "machines": machines }).into())
}

/// POST /machines — add a machine to the registry.
pub async fn create_machine(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateMachineReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let kind = body.kind.as_deref().unwrap_or("cnc_mill");
    let axes: &[String] = body.axes.as_deref().unwrap_or(&[]);
    let materials: &[String] = body.materials.as_deref().unwrap_or(&[]);
    let machine = pdm_db::create_machine(
        &state.pool,
        org,
        &body.name,
        kind,
        body.manufacturer.as_deref(),
        body.model.as_deref(),
        body.controller.as_deref(),
        body.capabilities.as_ref(),
        body.work_envelope.as_ref(),
        axes,
        materials,
        body.maintenance_status.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "machine": machine }).into())
}

/// GET /tools — the org's tool library.
pub async fn list_tools(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let tools = pdm_db::list_tools(&state.pool, org).await?;
    Ok(serde_json::json!({ "tools": tools }).into())
}

/// POST /tools — add a tool to the library.
pub async fn create_tool(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateToolReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let kind = body.kind.as_deref().unwrap_or("end_mill");
    let units = body.units.as_deref().unwrap_or("mm");
    let rotation = body.rotation.as_deref().unwrap_or("cw");
    for v in [units, rotation] {
        if !(v == "mm" || v == "in" || v == "cw" || v == "ccw") {
            return Err(AppError(PdmError::Validation(
                "units must be mm|in and rotation cw|ccw".into(),
            )));
        }
    }
    let mat: &[String] = body.material_compatibility.as_deref().unwrap_or(&[]);
    let tool = pdm_db::create_tool(
        &state.pool,
        org,
        &body.name,
        kind,
        body.description.as_deref(),
        body.vendor.as_deref(),
        body.part_number.as_deref(),
        body.link.as_deref(),
        units,
        rotation,
        body.flutes,
        body.tool_material.as_deref(),
        body.tool_number,
        body.dimensions.as_ref(),
        body.cutting_params.as_ref(),
        mat,
        body.inventory.unwrap_or(0),
        body.tool_life.as_ref(),
    )
    .await?;
    Ok(serde_json::json!({ "tool": tool }).into())
}

/// GET /tools/{id} — one tool (with its cutting-data sets and documents).
pub async fn get_tool(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let tool = pdm_db::get_tool(&state.pool, org, id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("tool".into())))?;
    let cutting_data = pdm_db::list_cutting_data(&state.pool, id).await?;
    let documents = pdm_db::list_tool_documents(&state.pool, id).await?;
    Ok(serde_json::json!({
        "tool": tool,
        "cutting_data": cutting_data,
        "documents": documents,
    })
    .into())
}

/// PUT /tools/{id} — update the tool. Absent fields keep their current value.
pub async fn update_tool(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateToolReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let cur = pdm_db::get_tool(&state.pool, org, id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("tool".into())))?;
    let units = body.units.as_deref().unwrap_or(&cur.units);
    let rotation = body.rotation.as_deref().unwrap_or(&cur.rotation);
    if !(units == "mm" || units == "in") {
        return Err(AppError(PdmError::Validation(
            "units must be mm or in".into(),
        )));
    }
    if !(rotation == "cw" || rotation == "ccw") {
        return Err(AppError(PdmError::Validation(
            "rotation must be cw or ccw".into(),
        )));
    }
    let name = body.name.as_deref().unwrap_or(&cur.name);
    let kind = body.kind.as_deref().unwrap_or(&cur.kind);
    let tool = pdm_db::update_tool(
        &state.pool,
        org,
        id,
        name,
        kind,
        body.description.as_deref().or(cur.description.as_deref()),
        body.vendor.as_deref().or(cur.vendor.as_deref()),
        body.part_number.as_deref().or(cur.part_number.as_deref()),
        body.link.as_deref().or(cur.link.as_deref()),
        units,
        rotation,
        body.flutes.or(cur.flutes),
        body.tool_material
            .as_deref()
            .or(cur.tool_material.as_deref()),
        body.tool_number.or(cur.tool_number),
        body.dimensions.as_ref().or(cur.dimensions.as_ref()),
        body.cutting_params.as_ref().or(cur.cutting_params.as_ref()),
        body.material_compatibility
            .as_ref()
            .unwrap_or(&cur.material_compatibility),
        body.inventory.unwrap_or(cur.inventory),
        body.tool_life.as_ref().or(cur.tool_life.as_ref()),
    )
    .await?;
    Ok(serde_json::json!({ "tool": tool }).into())
}

/// DELETE /tools/{id} — remove a tool (and its cutting data + documents).
pub async fn delete_tool(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    pdm_db::delete_tool(&state.pool, org, id).await?;
    Ok(serde_json::json!({ "ok": true }).into())
}

/// GET /tools/{id}/cutting-data
pub async fn list_tool_cutting_data(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    let rows = pdm_db::list_cutting_data(&state.pool, id).await?;
    Ok(serde_json::json!({ "cutting_data": rows }).into())
}

/// POST /tools/{id}/cutting-data
pub async fn create_tool_cutting_data(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<CuttingDataReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    let row = pdm_db::create_cutting_data(
        &state.pool,
        id,
        body.label.as_deref(),
        body.material.as_deref(),
        body.finish.as_deref(),
        body.spindle_speed,
        body.surface_speed,
        body.ramp_spindle_speed,
        body.cutting_feedrate,
        body.feed_per_tooth,
        body.lead_in_feedrate,
        body.lead_out_feedrate,
        body.transition_feedrate,
        body.ramp_feedrate,
        body.ramp_angle,
        body.plunge_feedrate,
        body.plunge_feed_per_rev,
    )
    .await?;
    Ok(serde_json::json!({ "cutting_data": row }).into())
}

/// PUT /tools/{id}/cutting-data/{cid}
pub async fn update_tool_cutting_data(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((id, cid)): Path<(Uuid, Uuid)>,
    Json(body): Json<CuttingDataReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    let row = pdm_db::update_cutting_data(
        &state.pool,
        id,
        cid,
        body.label.as_deref(),
        body.material.as_deref(),
        body.finish.as_deref(),
        body.spindle_speed,
        body.surface_speed,
        body.ramp_spindle_speed,
        body.cutting_feedrate,
        body.feed_per_tooth,
        body.lead_in_feedrate,
        body.lead_out_feedrate,
        body.transition_feedrate,
        body.ramp_feedrate,
        body.ramp_angle,
        body.plunge_feedrate,
        body.plunge_feed_per_rev,
    )
    .await?;
    Ok(serde_json::json!({ "cutting_data": row }).into())
}

/// DELETE /tools/{id}/cutting-data/{cid}
pub async fn delete_tool_cutting_data(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((id, cid)): Path<(Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    pdm_db::delete_cutting_data(&state.pool, id, cid).await?;
    Ok(serde_json::json!({ "ok": true }).into())
}

async fn require_tool_exists(pool: &sqlx::PgPool, org: Uuid, id: Uuid) -> Result<(), AppError> {
    pdm_db::get_tool(pool, org, id)
        .await?
        .map(|_| ())
        .ok_or_else(|| AppError(PdmError::NotFound("tool".into())))
}

/// GET /tools/{id}/documents
pub async fn list_tool_documents(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    let docs = pdm_db::list_tool_documents(&state.pool, id).await?;
    Ok(serde_json::json!({ "documents": docs }).into())
}

/// POST /tools/{id}/documents — attach an already-uploaded blob to the tool.
pub async fn add_tool_document(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<AddToolDocumentReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    let blob = pdm_db::get_blob_by_id(&state.pool, body.blob_id)
        .await?
        .filter(|b| b.org_id == org)
        .ok_or_else(|| AppError(PdmError::NotFound("blob".into())))?;
    let doc = pdm_db::create_tool_document(
        &state.pool,
        id,
        &body.filename,
        blob.id,
        blob.size_bytes,
        body.content_type.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "document": doc }).into())
}

/// GET /tools/{id}/documents/{doc_id}/download — stream the attached blob.
pub async fn download_tool_document(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((id, doc_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    let doc = pdm_db::get_tool_document(&state.pool, id, doc_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("document".into())))?;
    let blob = pdm_db::get_blob_by_id(&state.pool, doc.blob_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("blob for document".into())))?;
    let (size, body) = crate::blob_download::stored_body(&state.store, &blob.sha256).await?;
    let filename = doc.filename.replace('"', "");
    let response = axum::http::Response::builder()
        .status(200)
        .header(
            "content-type",
            doc.content_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".into()),
        )
        .header("content-length", size.to_string())
        .header(
            "content-disposition",
            format!("attachment; filename=\"{filename}\""),
        )
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))?;
    Ok(response)
}

/// DELETE /tools/{id}/documents/{doc_id}
pub async fn delete_tool_document(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((id, doc_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    require_tool_exists(&state.pool, org, id).await?;
    pdm_db::delete_tool_document(&state.pool, id, doc_id).await?;
    Ok(serde_json::json!({ "ok": true }).into())
}

/// GET /post-processors — the org's post-processors.
pub async fn list_post_processors(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let pps = pdm_db::list_post_processors(&state.pool, org).await?;
    Ok(serde_json::json!({ "post_processors": pps }).into())
}

/// POST /post-processors — add a post-processor.
pub async fn create_post_processor(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreatePostProcessorReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let pp = pdm_db::create_post_processor(
        &state.pool,
        org,
        &body.name,
        body.version.as_deref(),
        body.dialect.as_deref(),
        body.machine_kind.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "post_processor": pp }).into())
}

#[derive(Deserialize)]
pub struct CreateMfgSetupReq {
    pub item_id: Uuid,
    pub file_version_id: Option<Uuid>,
    pub name: String,
    pub stock: Option<serde_json::Value>,
    pub workholding: Option<String>,
    pub wcs: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateCamProjectReq {
    pub mfg_setup_id: Uuid,
    pub name: String,
    pub source: Option<String>,
    pub tool_ids: Option<Vec<Uuid>>,
    /// The CAM client that makes the project's programs, and its version.
    #[serde(default)]
    pub generator: Option<String>,
    #[serde(default)]
    pub generator_version: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateNcProgramReq {
    pub router_sheet: Option<pdm_db::RouterSheetInput>,
    pub item_id: Uuid,
    pub file_version_id: Option<Uuid>,
    pub mfg_setup_id: Option<Uuid>,
    pub cam_project_id: Option<Uuid>,
    pub machine_id: Option<Uuid>,
    pub post_processor_id: Option<Uuid>,
    pub post_processor_version: Option<String>,
    pub gcode_sha256: Option<String>,
    /// The file name for the G-code download. The server sends `<id>.nc` when it is not given.
    pub file_name: Option<String>,
    /// Made by the client. A request with an id that is stored already for this item returns
    /// the stored program with `duplicate: true`.
    #[serde(default)]
    pub id: Option<Uuid>,
    /// The CAM client that made the program, and its version.
    #[serde(default)]
    pub generator: Option<String>,
    #[serde(default)]
    pub generator_version: Option<String>,
    /// Messages the client raised while it made the program.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The input versions the program was made from.
    #[serde(default)]
    pub inputs: Vec<pdm_db::NcProgramInputIn>,
    /// The checks the client ran on the program. A failed check needs an acknowledge to release.
    #[serde(default)]
    pub checks: Vec<pdm_db::NcCheckIn>,
}

#[derive(Deserialize)]
pub struct CreateProductionJobReq {
    pub nc_program_id: Uuid,
    pub machine_id: Option<Uuid>,
    pub operator: Option<String>,
}

#[derive(Deserialize)]
pub struct SetJobStatusReq {
    pub status: String,
}

#[derive(Deserialize)]
pub struct CreateInspectionReq {
    pub production_job_id: Option<Uuid>,
    pub item_id: Option<Uuid>,
    pub passed: Option<bool>,
    pub notes: Option<String>,
    pub measured: Option<serde_json::Value>,
}

/// GET /mfg-setups
pub async fn list_mfg_setups(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    Ok(
        serde_json::json!({ "mfg_setups": pdm_db::list_mfg_setups(&state.pool, org).await? })
            .into(),
    )
}

/// POST /mfg-setups
pub async fn create_mfg_setup(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateMfgSetupReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let s = pdm_db::create_mfg_setup(
        &state.pool,
        org,
        body.item_id,
        body.file_version_id,
        &body.name,
        body.stock.as_ref(),
        body.workholding.as_deref(),
        body.wcs.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "mfg_setup": s }).into())
}

/// GET /cam-projects
pub async fn list_cam_projects(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    Ok(
        serde_json::json!({ "cam_projects": pdm_db::list_cam_projects(&state.pool, org).await? })
            .into(),
    )
}

/// POST /cam-projects
pub async fn create_cam_project(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateCamProjectReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let tools = body.tool_ids.clone().unwrap_or_default();
    let c = pdm_db::create_cam_project(
        &state.pool,
        org,
        body.mfg_setup_id,
        &body.name,
        body.source.as_deref(),
        &tools,
        body.generator.as_deref(),
        body.generator_version.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "cam_project": c }).into())
}

/// GET /cam-projects/{id}/events: the build and refresh events of a CAM project, newest first.
/// Any signed-in user may read them.
pub async fn list_cam_project_events(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let events = pdm_db::list_cam_project_events(&state.pool, org, id).await?;
    Ok(serde_json::json!({ "events": events }).into())
}

/// POST /cam-projects/{id}/events: record a build or refresh of a CAM project. A report with an
/// id already recorded for this project answers with that row and `duplicate: true`, and adds no
/// audit event. A refresh moves the setup to the event's version.
pub async fn create_cam_project_event(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<pdm_db::CamProjectEventIn>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    let (event, duplicate) =
        pdm_db::record_cam_project_event(&state.pool, org, id, user.id, &body, chrono::Utc::now())
            .await?;
    if !duplicate {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            if event.event == "built" {
                "cam_project.built"
            } else {
                "cam_project.refreshed"
            },
            "cam_project",
            Some(id),
            Some(serde_json::json!({
                "file_version_id": event.file_version_id,
                "warnings": event.warnings.len(),
            })),
        )
        .await?;
    }
    Ok(serde_json::json!({ "event": event, "duplicate": duplicate }).into())
}

/// Whether the caller sees unreleased NC programs. Editors and admins do. Viewers, operators and
/// a service token see released programs only, in every list and in the file download.
pub(crate) fn sees_unreleased(authed: &Authed) -> bool {
    authed
        .user
        .as_ref()
        .is_some_and(|u| role_level(&u.role) >= role_level("editor"))
}

/// The optional query of `GET /nc-programs`. `released=true` gives released programs only.
/// `item_id` and `cam_project_id` keep the programs of one item or one CAM project.
#[derive(Deserialize, Default)]
pub struct NcListQuery {
    pub released: Option<bool>,
    pub item_id: Option<Uuid>,
    pub cam_project_id: Option<Uuid>,
}

/// GET /nc-programs
pub async fn list_nc_programs(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(query): Query<NcListQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let mut programs =
        pdm_db::list_nc_programs_filtered(&state.pool, org, query.item_id, query.cam_project_id)
            .await?;
    if query.released == Some(true) || !sees_unreleased(&authed) {
        programs.retain(|p| p.released);
    }
    Ok(serde_json::json!({ "nc_programs": programs }).into())
}

/// GET /nc-programs/{id}: one NC program. Below the editor role only a released program is shown.
/// An unreleased one gets the 404 of an unknown id.
pub async fn get_nc_program(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let program = pdm_db::get_nc_program(&state.pool, org, id)
        .await?
        .filter(|p| p.released || sees_unreleased(&authed))
        .ok_or_else(|| AppError(PdmError::NotFound(format!("NC program {id}"))))?;
    Ok(serde_json::json!({ "nc_program": program }).into())
}

/// POST /nc-programs
pub async fn create_nc_program(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateNcProgramReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    let prov = pdm_db::NcProgramProvenance {
        id: body.id,
        router_sheet: body.router_sheet,
        generator: body.generator,
        generator_version: body.generator_version,
        warnings: body.warnings,
        inputs: body.inputs,
        checks: body.checks,
    };
    let (n, duplicate) = pdm_db::create_nc_program(
        &state.pool,
        org,
        body.item_id,
        body.file_version_id,
        body.mfg_setup_id,
        body.cam_project_id,
        body.machine_id,
        body.post_processor_id,
        body.post_processor_version.as_deref(),
        body.gcode_sha256.as_deref(),
        body.file_name.as_deref(),
        &prov,
        user.id,
    )
    .await?;
    Ok(serde_json::json!({ "nc_program": n, "duplicate": duplicate }).into())
}

/// The optional body of `POST /nc-programs/{id}/release`. An empty body means no note and no
/// acknowledge.
#[derive(Deserialize, Default)]
pub struct NcReleaseReq {
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub acknowledge: bool,
}

/// The optional body of `POST /nc-programs/{id}/withdraw`.
#[derive(Deserialize, Default)]
pub struct NcNoteReq {
    #[serde(default)]
    pub note: String,
}

/// Read an optional JSON body. An empty body gives the default value.
fn optional_json_body<T: serde::de::DeserializeOwned + Default>(
    bytes: &[u8],
) -> Result<T, AppError> {
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    serde_json::from_slice(bytes).map_err(|e| {
        AppError(PdmError::BadRequest(format!(
            "the body is not valid JSON: {e}"
        )))
    })
}

/// POST /nc-programs/{id}/release
pub async fn release_nc_program(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    let req: NcReleaseReq = optional_json_body(&body)?;
    let note = req.note.trim().to_string();
    let n =
        pdm_db::release_nc_program(&state.pool, org, id, user.id, &note, req.acknowledge).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "nc_program.released",
        "nc_program",
        Some(id),
        Some(serde_json::json!({
            "note": note,
            "acknowledged": req.acknowledge && n.outdated,
            "warnings": n.warnings.len(),
            "failed_checks": n.failed_checks,
        })),
    )
    .await?;
    Ok(serde_json::json!({ "nc_program": n }).into())
}

/// POST /nc-programs/{id}/withdraw
pub async fn withdraw_nc_program(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    let req: NcNoteReq = optional_json_body(&body)?;
    let note = req.note.trim().to_string();
    let n = pdm_db::withdraw_nc_program(&state.pool, org, id, user.id, &note).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "nc_program.withdrawn",
        "nc_program",
        Some(id),
        Some(serde_json::json!({ "note": note })),
    )
    .await?;
    Ok(serde_json::json!({ "nc_program": n }).into())
}

/// GET /nc-programs/{id}/releases: the release log, oldest first.
pub async fn list_nc_program_releases(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_user(&authed)?;
    let org = require_org(&authed);
    let releases = pdm_db::list_nc_program_releases(&state.pool, org, id).await?;
    Ok(serde_json::json!({ "releases": releases }).into())
}

/// The name in `content-disposition`. Quotes are removed. A non-ASCII character becomes `_`,
/// because a header value holds ASCII only. An NC program with no name gets `<id>.nc`.
fn nc_download_name(program: &pdm_core::NcProgram) -> String {
    let name: String = program
        .file_name
        .as_deref()
        .unwrap_or_default()
        .replace('"', "")
        .chars()
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();
    if name.trim().is_empty() {
        format!("{}.nc", program.id)
    } else {
        name
    }
}

/// GET /nc-programs/{id}/inputs: the input versions of an NC program, by role. Below the editor
/// role only a released program is shown. An unreleased one gets the 404 of an unknown id.
pub async fn list_nc_program_inputs(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    pdm_db::get_nc_program(&state.pool, org, id)
        .await?
        .filter(|p| p.released || sees_unreleased(&authed))
        .ok_or_else(|| AppError(PdmError::NotFound(format!("NC program {id}"))))?;
    let inputs = pdm_db::list_nc_program_inputs(&state.pool, org, id).await?;
    Ok(serde_json::json!({ "inputs": inputs }).into())
}

/// GET and HEAD /nc-programs/{id}/file: the G-code file of an NC program. Below the editor role
/// only a released program is served. A GET adds one pull row. A HEAD adds none and sends no
/// body.
pub async fn download_nc_program_file(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    method: axum::http::Method,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let program = pdm_db::get_nc_program(&state.pool, org, id)
        .await?
        .filter(|p| p.released || sees_unreleased(&authed))
        .ok_or_else(|| AppError(PdmError::NotFound(format!("NC program {id}"))))?;
    let sha = program.gcode_sha256.clone().ok_or_else(|| {
        AppError(PdmError::conflict_because(
            "no_program_file",
            "this program has no G-code file",
        ))
    })?;
    // A digest with no upload in the organization has no file either.
    let blob = pdm_db::get_blob_by_sha(&state.pool, org, &sha)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::conflict_because(
                "no_program_file",
                "this program has no G-code file",
            ))
        })?;

    let (length, body) = if method == axum::http::Method::GET {
        let (size, body) = crate::blob_download::stored_body(&state.store, &blob.sha256).await?;
        pdm_db::record_nc_program_pull(
            &state.pool,
            org,
            id,
            &blob.sha256,
            authed.user.as_ref().map(|u| u.id),
        )
        .await?;
        (size.to_string(), body)
    } else {
        (blob.size_bytes.to_string(), axum::body::Body::empty())
    };
    let response = axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/octet-stream")
        .header("content-length", length)
        .header("content-digest", format!("sha-256={}", blob.sha256))
        .header(
            "content-disposition",
            format!("attachment; filename=\"{}\"", nc_download_name(&program)),
        )
        .body(body)
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))?;
    Ok(response)
}

/// GET /nc-programs/{id}/pulls: who downloaded the G-code file, newest first. Editors only.
pub async fn list_nc_program_pulls(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let pulls = pdm_db::list_nc_program_pulls(&state.pool, org, id).await?;
    Ok(serde_json::json!({ "pulls": pulls }).into())
}

/// POST /nc-programs/{id}/floor-edits: a shop-floor edit of a pulled NC program. Any signed-in
/// user may report one. A report with an id already recorded answers with that row and
/// `duplicate: true`, and adds no audit event.
pub async fn create_nc_program_floor_edit(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<pdm_db::NcFloorEditIn>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "viewer")?.clone();
    let org = require_org(&authed);
    let (floor_edit, duplicate) =
        pdm_db::record_nc_program_floor_edit(&state.pool, org, id, user.id, &body).await?;
    if !duplicate {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "nc_program.floor_edit",
            "nc_program",
            Some(id),
            Some(serde_json::json!({
                "sha256_after": floor_edit.sha256_after,
                "lines_added": floor_edit.lines_added,
                "lines_removed": floor_edit.lines_removed,
            })),
        )
        .await?;
    }
    Ok(serde_json::json!({ "floor_edit": floor_edit, "duplicate": duplicate }).into())
}

/// GET /nc-programs/{id}/floor-edits: the floor-edit log, newest first. Editors only.
pub async fn list_nc_program_floor_edits(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let floor_edits = pdm_db::list_nc_program_floor_edits(&state.pool, org, id).await?;
    Ok(serde_json::json!({ "floor_edits": floor_edits }).into())
}

/// GET /production-jobs
pub async fn list_production_jobs(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    Ok(serde_json::json!({ "production_jobs": pdm_db::list_production_jobs(&state.pool, org).await? }).into())
}

/// POST /production-jobs
pub async fn create_production_job(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateProductionJobReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    let j = pdm_db::create_production_job(
        &state.pool,
        org,
        body.nc_program_id,
        body.machine_id,
        body.operator.as_deref(),
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "production_job.created",
        "production_job",
        Some(j.id),
        Some(serde_json::json!({ "status": j.status })),
    )
    .await?;
    Ok(serde_json::json!({ "production_job": j }).into())
}

/// POST /production-jobs/{id}/status
pub async fn set_production_job_status(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<SetJobStatusReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "operator")?.clone();
    let org = require_org(&authed);
    let j = pdm_db::set_production_job_status(&state.pool, org, id, &body.status).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "production_job.status_changed",
        "production_job",
        Some(j.id),
        Some(serde_json::json!({ "status": j.status })),
    )
    .await?;
    Ok(serde_json::json!({ "production_job": j }).into())
}

/// GET /inspections
pub async fn list_inspections(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    Ok(
        serde_json::json!({ "inspections": pdm_db::list_inspections(&state.pool, org).await? })
            .into(),
    )
}

/// POST /inspections
pub async fn create_inspection(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateInspectionReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "operator")?;
    let org = require_org(&authed);
    let i = pdm_db::create_inspection(
        &state.pool,
        org,
        body.production_job_id,
        body.item_id,
        body.passed,
        body.notes.as_deref(),
        body.measured.as_ref(),
    )
    .await?;
    Ok(serde_json::json!({ "inspection": i }).into())
}

/// GET /items/{item_id}/manufacturing — the item's MFG chain status (dashboard / robotics workflow).
pub async fn item_manufacturing(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let setups: Vec<_> = pdm_db::list_mfg_setups(&state.pool, org).await?;
    let cam_projects: Vec<_> = pdm_db::list_cam_projects(&state.pool, org).await?;
    let nc_programs: Vec<_> = pdm_db::list_nc_programs(&state.pool, org).await?;
    let jobs: Vec<_> = pdm_db::list_production_jobs(&state.pool, org).await?;
    let inspections: Vec<_> = pdm_db::list_inspections(&state.pool, org).await?;

    let item_setups: Vec<_> = setups
        .into_iter()
        .filter(|s| s.item_id == item_id)
        .collect();
    let item_setup_ids: std::collections::HashSet<Uuid> =
        item_setups.iter().map(|s| s.id).collect();
    let item_cam: Vec<_> = cam_projects
        .into_iter()
        .filter(|c| item_setup_ids.contains(&c.mfg_setup_id))
        .collect();
    let item_nc: Vec<_> = nc_programs
        .into_iter()
        .filter(|n| n.item_id == item_id)
        .collect();
    let sees = sees_unreleased(&authed);
    // The jobs and the status use every program. Only the list shown below hides unreleased ones.
    let shown_nc: Vec<_> = item_nc.iter().filter(|n| sees || n.released).collect();
    let item_nc_ids: std::collections::HashSet<Uuid> = item_nc.iter().map(|n| n.id).collect();
    let item_jobs: Vec<_> = jobs
        .into_iter()
        .filter(|j| item_nc_ids.contains(&j.nc_program_id))
        .collect();
    let item_job_ids: std::collections::HashSet<Uuid> = item_jobs.iter().map(|j| j.id).collect();
    let item_inspections: Vec<_> = inspections
        .into_iter()
        .filter(|i| {
            i.item_id == Some(item_id)
                || i.production_job_id
                    .is_some_and(|j| item_job_ids.contains(&j))
        })
        .collect();

    let in_machining = item_jobs.iter().any(|j| j.status == "in_progress");
    let done = item_jobs.iter().any(|j| j.status == "done");
    let released = item_nc.iter().any(|n| n.released);
    let status: String = if in_machining {
        "being_machined".into()
    } else if done {
        match item_inspections.iter().find(|i| i.passed.is_some()) {
            Some(i) if i.passed == Some(true) => "completed".into(),
            Some(_) => "rejected".into(),
            None => "awaiting_inspection".into(),
        }
    } else if released {
        "ready_for_machining".into()
    } else if !item_cam.is_empty() {
        "in_cam".into()
    } else if !item_setups.is_empty() {
        "needs_cad".into()
    } else {
        "none".into()
    };

    Ok(serde_json::json!({
        "item_id": item_id,
        "status": status,
        "mfg_setups": item_setups,
        "cam_projects": item_cam,
        "nc_programs": shown_nc,
        "production_jobs": item_jobs,
        "inspections": item_inspections,
    })
    .into())
}

/// GET /manufacturing/dashboard — org-wide MFG workflow status (robotics kanban): each part that
/// has any manufacturing activity, bucketed by where it is in the chain.
pub async fn manufacturing_dashboard(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let setups: Vec<_> = pdm_db::list_mfg_setups(&state.pool, org).await?;
    let cam: Vec<_> = pdm_db::list_cam_projects(&state.pool, org).await?;
    let nc: Vec<_> = pdm_db::list_nc_programs(&state.pool, org).await?;
    let jobs: Vec<_> = pdm_db::list_production_jobs(&state.pool, org).await?;
    let inspections: Vec<_> = pdm_db::list_inspections(&state.pool, org).await?;

    let mut item_ids: std::collections::BTreeSet<Uuid> = std::collections::BTreeSet::new();
    for s in &setups {
        item_ids.insert(s.item_id);
    }
    for n in &nc {
        item_ids.insert(n.item_id);
    }

    let sees = sees_unreleased(&authed);
    let mut items: Vec<serde_json::Value> = Vec::new();
    for item_id in &item_ids {
        let i_setups: Vec<_> = setups.iter().filter(|s| &s.item_id == item_id).collect();
        let i_setup_ids: std::collections::HashSet<Uuid> = i_setups.iter().map(|s| s.id).collect();
        let i_cam: Vec<_> = cam
            .iter()
            .filter(|c| i_setup_ids.contains(&c.mfg_setup_id))
            .collect();
        let i_nc: Vec<_> = nc.iter().filter(|n| &n.item_id == item_id).collect();
        let i_nc_ids: std::collections::HashSet<Uuid> = i_nc.iter().map(|n| n.id).collect();
        let i_jobs: Vec<_> = jobs
            .iter()
            .filter(|j| i_nc_ids.contains(&j.nc_program_id))
            .collect();
        let i_job_ids: std::collections::HashSet<Uuid> = i_jobs.iter().map(|j| j.id).collect();
        let i_insp: Vec<_> = inspections
            .iter()
            .filter(|i| {
                i.item_id == Some(*item_id)
                    || i.production_job_id.is_some_and(|j| i_job_ids.contains(&j))
            })
            .collect();

        let in_machining = i_jobs.iter().any(|j| j.status == "in_progress");
        let done = i_jobs.iter().any(|j| j.status == "done");
        let released = i_nc.iter().any(|n| n.released);
        let status: String = if in_machining {
            "being_machined".into()
        } else if done {
            match i_insp.iter().find(|i| i.passed.is_some()) {
                Some(i) if i.passed == Some(true) => "completed".into(),
                Some(_) => "rejected".into(),
                None => "awaiting_inspection".into(),
            }
        } else if released {
            "ready_for_machining".into()
        } else if !i_cam.is_empty() {
            "in_cam".into()
        } else {
            "needs_cad".into()
        };
        items.push(serde_json::json!({
            "item_id": item_id,
            "status": status,
            "nc_programs": i_nc.iter().filter(|n| sees || n.released).count(),
            "production_jobs": i_jobs.len(),
        }));
    }

    let mut buckets: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for it in &items {
        if let Some(s) = it["status"].as_str() {
            *buckets.entry(s.to_string()).or_insert(0) += 1;
        }
    }
    Ok(serde_json::json!({ "items": items, "buckets": buckets }).into())
}

pub(crate) async fn owned_item(
    state: &AppState,
    org: Uuid,
    item_id: Uuid,
) -> Result<pdm_core::Item, AppError> {
    pdm_db::get_item(&state.pool, item_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("item {item_id}"))))
}
