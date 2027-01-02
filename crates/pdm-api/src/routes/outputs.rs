//! Outputs, packages and sheet metal routes.

use super::common::*;
use super::mfg::owned_item;
use super::nesting::NestPartReq;
use super::nesting::resolve_part_source;

#[derive(Deserialize)]
pub struct FlatPatternExportQuery {
    pub items: String,
}

#[derive(Deserialize)]
pub struct CreatePrintJobReq {
    pub item_id: Uuid,
    pub file_version_id: Option<Uuid>,
    pub printer_id: Option<Uuid>,
    pub material: Option<String>,
    pub slicer_profile: Option<String>,
    pub orientation: Option<String>,
    pub supports: Option<bool>,
    pub layer_height_mm: Option<f64>,
    pub estimated_minutes: Option<i32>,
    pub machine_file_sha: Option<String>,
}

#[derive(Deserialize)]
pub struct SetPrintJobStatusReq {
    pub status: String,
}

#[derive(Deserialize)]
pub struct CreateSheetMetalReq {
    pub item_id: Uuid,
    pub file_version_id: Option<Uuid>,
    pub material: Option<String>,
    pub thickness_mm: Option<f64>,
    pub bend_radius_mm: Option<f64>,
    pub k_factor: Option<f64>,
    pub bend_table: Option<serde_json::Value>,
    pub flat_pattern_sha: Option<String>,
    pub cutting_operation: Option<String>,
    pub forming_operation: Option<String>,
}

/// GET /print-jobs
pub async fn list_print_jobs(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    Ok(
        serde_json::json!({ "print_jobs": pdm_db::list_print_jobs(&state.pool, org).await? })
            .into(),
    )
}

/// POST /print-jobs
pub async fn create_print_job(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreatePrintJobReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    let p = pdm_db::create_print_job(
        &state.pool,
        org,
        body.item_id,
        body.file_version_id,
        body.printer_id,
        body.material.as_deref(),
        body.slicer_profile.as_deref(),
        body.orientation.as_deref(),
        body.supports.unwrap_or(false),
        body.layer_height_mm,
        body.estimated_minutes,
        body.machine_file_sha.as_deref(),
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "print_job.created",
        "print_job",
        Some(p.id),
        Some(serde_json::json!({ "status": p.status, "item_id": body.item_id })),
    )
    .await?;
    Ok(serde_json::json!({ "print_job": p }).into())
}

/// POST /print-jobs/{id}/status
pub async fn set_print_job_status(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(id): Path<Uuid>,
    Json(body): Json<SetPrintJobStatusReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "operator")?.clone();
    let org = require_org(&authed);
    let p = pdm_db::set_print_job_status(&state.pool, org, id, &body.status).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "print_job.status_changed",
        "print_job",
        Some(p.id),
        Some(serde_json::json!({ "status": p.status })),
    )
    .await?;
    Ok(serde_json::json!({ "print_job": p }).into())
}

/// GET /sheet-metal
pub async fn list_sheet_metal(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    Ok(
        serde_json::json!({ "sheet_metal": pdm_db::list_sheet_metal(&state.pool, org).await? })
            .into(),
    )
}

/// POST /sheet-metal
pub async fn create_sheet_metal(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateSheetMetalReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let s = pdm_db::create_sheet_metal(
        &state.pool,
        org,
        body.item_id,
        body.file_version_id,
        body.material.as_deref(),
        body.thickness_mm,
        body.bend_radius_mm,
        body.k_factor,
        body.bend_table.as_ref(),
        body.flat_pattern_sha.as_deref(),
        body.cutting_operation.as_deref(),
        body.forming_operation.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "sheet_metal_spec": s }).into())
}

/// Marks a 3D model as a sheet-metal part (or edits its spec). The presence
/// of a spec row is what distinguishes sheet-metal parts from other items
/// in the listings and enables flat-pattern export.
#[derive(Deserialize)]
pub struct SaveItemSheetMetalReq {
    pub material: Option<String>,
    pub thickness_mm: Option<f64>,
    pub bend_radius_mm: Option<f64>,
    pub k_factor: Option<f64>,
}

/// GET /items/{item_id}/sheet-metal — the item's sheet-metal spec, if any,
/// plus its router-part state when it is one.
pub async fn item_sheet_metal(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let spec = pdm_db::get_item_sheet_metal(&state.pool, org, item_id).await?;
    let router_part = pdm_db::is_onshape_router_part(&state.pool, org, item_id).await?;
    let onshape_origin = pdm_db::list_properties(&state.pool, item_id)
        .await
        .map(|props| {
            props.iter().any(|p| {
                p.prop_key == "onshape.document_id"
                    && p.value.as_str().is_some_and(|v| !v.trim().is_empty())
            })
        })
        .unwrap_or(false);
    let mut out = serde_json::json!({
        "sheet_metal_spec": spec,
        "item_id": item_id,
        "router_part": router_part,
        "onshape_origin": onshape_origin,
        "router_status": null,
        "router_error": null,
    });
    if router_part {
        // Ready when the item carries a flat pattern; generating while a
        // conversion or flat-pattern job for the head runs; failed with the
        // job's reason when the last such job died.
        let file = pdm_db::get_file(&state.pool, item_id).await?;
        let head = match file {
            Some(f) => pdm_db::get_head_version(&state.pool, f.id).await?,
            None => None,
        };
        if spec.as_ref().is_some_and(|s| s.flat_pattern_sha.is_some()) {
            out["router_status"] = serde_json::json!("ready");
        } else if let Some(head) = head {
            if pdm_db::active_job_for_version(&state.pool, org, "sheet.flat-pattern", head.id)
                .await?
                .is_some()
                || pdm_db::active_job_for_version(&state.pool, org, "cad.solidcraft", head.id)
                    .await?
                    .is_some()
            {
                out["router_status"] = serde_json::json!("generating");
            } else if let Some(err) = sqlx::query_scalar::<_, String>(
                "SELECT last_error FROM jobs WHERE org_id = $1 \
                 AND payload->>'version_id' = $2 \
                 AND kind IN ('sheet.flat-pattern', 'cad.solidcraft') \
                 AND status IN ('failed', 'dead') \
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(org)
            .bind(head.id.to_string())
            .fetch_optional(&state.pool)
            .await
            .map_err(PdmError::Db)?
            {
                out["router_status"] = serde_json::json!("failed");
                out["router_error"] = serde_json::json!(err);
            } else {
                out["router_status"] = serde_json::json!("none");
            }
        }
    }
    Ok(out.into())
}

/// POST /items/{item_id}/sheet-metal — create or update the spec.
pub async fn save_item_sheet_metal(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<SaveItemSheetMetalReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let s = pdm_db::upsert_item_sheet_metal(
        &state.pool,
        org,
        item_id,
        body.material.as_deref(),
        body.thickness_mm,
        body.bend_radius_mm,
        body.k_factor,
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.sheet_metal",
        "item",
        Some(item_id),
        None,
    )
    .await?;
    Ok(serde_json::json!({ "sheet_metal_spec": s }).into())
}

/// POST /items/{item_id}/flat-pattern — attach a generated flat-pattern DXF
/// (raw bytes). The blob is content-addressed like every other upload.
pub async fn upload_item_flat_pattern(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    body: Bytes,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    if body.is_empty() {
        return Err(AppError(PdmError::Validation("empty upload".into())));
    }
    if body.len() as u64 > state.max_upload {
        return Err(AppError(PdmError::Validation(format!(
            "flat pattern exceeds the {} byte upload limit",
            state.max_upload
        ))));
    }
    let (sha, size) = state
        .store
        .put_content_addressed(&body)
        .await
        .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
    pdm_db::upload_blob(
        &state.pool,
        org,
        &sha,
        i64::try_from(size).map_err(|_| PdmError::Validation("file too large".into()))?,
        &sha,
    )
    .await?;
    let s = pdm_db::set_item_flat_pattern(&state.pool, org, item_id, &sha).await?;
    // Pin a revision-bound artifact to the item's head version so nests can
    // reference the exact CAD revision this uploaded DXF belongs to.
    if let Ok(Some(file)) = pdm_db::get_file(&state.pool, item_id).await
        && let Ok(Some(head)) = pdm_db::get_head_version(&state.pool, file.id).await
    {
        let _ = pdm_db::create_flat_pattern_artifact(
            &state.pool,
            org,
            item_id,
            head.id,
            &sha,
            i64::try_from(size).map_err(|_| PdmError::Validation("file too large".into()))?,
            "uploaded",
            "user upload",
            "unknown",
            "uploaded flat pattern",
        )
        .await;
        // Record it in the item's output registry too (issue #86), marked as
        // attached by hand so it is never mistaken for a generated file.
        let _ = pdm_db::create_item_output(
            &state.pool,
            org,
            item_id,
            pdm_core::ItemOutput::KIND_FLAT_PATTERN_DXF,
            &sha,
            i64::try_from(size).map_err(|_| PdmError::Validation("file too large".into()))?,
            head.id,
            "uploaded",
            "user upload",
            &serde_json::json!({}),
        )
        .await;
    }
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.flat_pattern",
        "item",
        Some(item_id),
        None,
    )
    .await?;
    Ok(serde_json::json!({ "sheet_metal_spec": s }).into())
}

/// POST /items/{item_id}/flat-pattern/generate — queue a `sheet.flat-pattern`
/// job: run the engine's `sheet.export_dxf` on the head version's design and
/// attach the result to the item's sheet-metal spec.
pub async fn generate_item_flat_pattern(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let file = pdm_db::get_file(&state.pool, item_id)
        .await?
        .ok_or_else(|| AppError(PdmError::Validation("item has no file yet".into())))?;
    let head = pdm_db::get_head_version(&state.pool, file.id)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::Validation(
                "item has no checked-in version yet".into(),
            ))
        })?;
    let payload = serde_json::json!({
        "version_id": head.id,
        "item_id": item_id,
        "filename": file.filename,
    });
    let job = pdm_db::enqueue_job(&state.pool, org, "sheet.flat-pattern", &payload).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.flat_pattern_generate",
        "item",
        Some(item_id),
        None,
    )
    .await?;
    Ok(serde_json::json!({ "job": job, "item_id": item_id }).into())
}

/// POST /items/{item_id}/router-part — make (or unmake) an existing
/// Onshape-sourced item a router part. Making it queues the head version's
/// conversion or flat pattern, as a router send would.
pub async fn set_item_router_part(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?;
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let make = body
        .get("make")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| AppError(PdmError::Validation("make must be true or false".into())))?;
    if make {
        // Only Onshape-sourced items can be made router parts.
        let origin = pdm_db::list_properties(&state.pool, item_id)
            .await
            .map(|props| {
                props.iter().any(|p| {
                    p.prop_key == "onshape.document_id"
                        && p.value.as_str().is_some_and(|v| !v.trim().is_empty())
                })
            })
            .unwrap_or(false);
        if !origin {
            return Err(AppError(PdmError::BadRequest(
                "only items imported from Onshape can be made router parts".into(),
            )));
        }
        let cli_ready = std::env::var("PDM_SOLVECRAFT_CLI").is_ok_and(|p| !p.trim().is_empty())
            && pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::CadCli)
                .await?
                .enabled;
        if !cli_ready {
            return Err(AppError(PdmError::BadRequest(
                "Making a router part requires the SolidCraft CLI to be configured and enabled in Settings › System".into(),
            )));
        }
        let job_id = pdm_db::set_onshape_router_part(&state.pool, org, item_id).await?;
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "item.router_part",
            "item",
            Some(item_id),
            None,
        )
        .await?;
        return Ok(serde_json::json!({
            "router_part": true,
            "job": job_id.map(|id| serde_json::json!({"id": id})),
        })
        .into());
    }
    pdm_db::clear_onshape_router_part(&state.pool, org, item_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.router_part_unmark",
        "item",
        Some(item_id),
        None,
    )
    .await?;
    Ok(serde_json::json!({ "router_part": false }).into())
}

/// The export unit the requester gets: their own override where they set one,
/// the organization default otherwise (`pdm_core::units`). A caller without a
/// user identity (a token with no user behind it) gets the organization default.
async fn effective_export_unit(
    state: &AppState,
    authed: &Authed,
) -> Result<pdm_core::units::LengthUnit, AppError> {
    let org = pdm_db::get_org_units(&state.pool, authed.org_id).await?;
    let user = match authed.user_id() {
        Some(id) => pdm_db::get_user_unit_prefs(&state.pool, id).await?,
        None => pdm_core::units::UserUnitPrefs::default(),
    };
    Ok(org.with_user_overrides(&user).export)
}

/// Rescale a stored flat-pattern DXF into the requester's export unit: the
/// geometry and the `$INSUNITS` header follow the unit, so a CAD program reads
/// the file at the right size. `None` means the stored bytes are what the
/// requester gets: millimetres, or a file that cannot be read as DXF (an
/// unsupported entity) — it stays a valid file, in its own units.
fn dxf_rescaled_for_export(data: &[u8], unit: pdm_core::units::LengthUnit) -> Option<Vec<u8>> {
    if unit != pdm_core::units::LengthUnit::Inch {
        return None;
    }
    match pdm_nesting::dxf::convert_units(
        &String::from_utf8_lossy(data),
        pdm_nesting::dxf::Unit::Inch,
    ) {
        Ok(out) => Some(out.into_bytes()),
        Err(_) => None,
    }
}

/// GET /items/{item_id}/flat-pattern — download the item's flat-pattern DXF.
pub async fn download_item_flat_pattern(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let item = owned_item(&state, org, item_id).await?;
    let spec = pdm_db::get_item_sheet_metal(&state.pool, org, item_id)
        .await?
        .and_then(|s| s.flat_pattern_sha)
        .ok_or_else(|| {
            AppError(PdmError::NotFound(format!(
                "item {} has no flat pattern attached",
                item.part_number
            )))
        })?;
    let blob = pdm_db::get_blob_by_sha(&state.pool, org, &spec)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("flat pattern blob".into())))?;
    let data = state
        .store
        .get_by_sha(&blob.sha256)
        .await
        .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
    // The stored flat pattern is rescaled into the requester's export unit
    // (Settings › Units); a file that cannot be rescaled is served as stored.
    let unit = effective_export_unit(&state, &authed).await?;
    let data = dxf_rescaled_for_export(&data, unit).unwrap_or(data);
    // The digest describes the bytes this response serves, converted or not.
    let digest = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(&data);
        hex::encode(h.finalize())
    };
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/dxf")
        .header("content-length", data.len().to_string())
        .header("content-digest", format!("sha-256={digest}"))
        .header(
            "content-disposition",
            format!(
                "attachment; filename=\"{}-flat.dxf\"",
                item.part_number
                    .chars()
                    .map(|c| if matches!(c, '/' | '\\' | ':') {
                        '_'
                    } else {
                        c
                    })
                    .collect::<String>()
            ),
        )
        .body(axum::body::Body::from(data))
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))
}

/// Resolve the item's nestable flat-pattern DXF text (latest revision-bound
/// artifact → spec pointer → head DXF version).
async fn flat_pattern_text(state: &AppState, org: Uuid, item_id: Uuid) -> Result<String, AppError> {
    let req = NestPartReq {
        item_id,
        file_version_id: None,
        layer_cut: None,
        layers_mark: None,
        layer_roles: None,
        unit: None,
        quantity: 1,
        mirror: false,
        allow_mirror: true,
        grain: None,
        step_angle: 90.0,
        priority: 1,
        label: None,
        use_bounding_box: false,
        common_edge: false,
        min_qty: 0,
        filler_qty: 0,
        filler: false,
    };
    let src = resolve_part_source(state, org, &req).await?;
    let blob = pdm_db::get_blob_by_sha(&state.pool, org, &src.dxf_sha)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound("flat pattern blob".into())))?;
    let data = state
        .store
        .get_by_sha(&blob.sha256)
        .await
        .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
    String::from_utf8(data).map_err(|e| {
        AppError(PdmError::Validation(format!(
            "flat pattern is not UTF-8: {e}"
        )))
    })
}

/// GET /items/{item_id}/flat-pattern/preview — an SVG preview of the item's
/// flat pattern for the nest part picker (profile / holes / marks).
pub async fn flat_pattern_preview(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let text = flat_pattern_text(&state, org, item_id).await?;
    let dxf = pdm_nesting::dxf::parse(&text)
        .map_err(|e| AppError(PdmError::Validation(e.to_string())))?;
    let (cuts, marks) = pdm_nesting::part::auto_layers(&dxf, &[]);
    let prims = pdm_nesting::dxf::to_mm(&dxf, "unknown", "unknown");
    let assembled = pdm_nesting::part::assemble(
        &prims,
        &cuts,
        &marks,
        pdm_nesting::part::DEFAULT_CHORD_TOL,
        pdm_nesting::part::DEFAULT_JOIN_TOL,
    )
    .map_err(|e| AppError(PdmError::Validation(format!("{e:?}"))))?;
    let svg = pdm_nesting::sheet::render_parts_preview(&assembled.parts, 320.0, 200.0);
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "image/svg+xml")
        .body(axum::body::Body::from(svg))
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))
}

/// GET /items/{item_id}/flat-pattern/layers — the layers of the item's
/// nestable flat pattern, each with the role the nest would guess for it:
/// "cut", "blind" (with the depth a `DEPTH_<mm>` name carries) or "mark".
/// The nest panel lists these as the part line's layer-role options, so a
/// line can pin what each layer is instead of leaving it to the names.
pub async fn flat_pattern_layers(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let text = flat_pattern_text(&state, org, item_id).await?;
    let dxf = pdm_nesting::dxf::parse(&text)
        .map_err(|e| AppError(PdmError::Validation(e.to_string())))?;
    let (_cuts, marks) = pdm_nesting::part::auto_layers(&dxf, &[]);
    let mut layers: Vec<String> = Vec::new();
    for p in &dxf.primitives {
        let l = p.layer();
        if !layers.iter().any(|x| x.eq_ignore_ascii_case(&l)) {
            layers.push(l);
        }
    }
    let rows = layers
        .into_iter()
        .map(|l| {
            let depth = pdm_nesting::cnc_layers::blind_depth(&l);
            let auto = if marks.iter().any(|m| m.eq_ignore_ascii_case(&l)) {
                "mark"
            } else if depth.is_some() {
                "blind"
            } else {
                "cut"
            };
            serde_json::json!({ "layer": l, "auto": auto, "depth_mm": depth })
        })
        .collect::<Vec<_>>();
    Ok(serde_json::json!({ "item_id": item_id, "layers": rows }).into())
}

/// GET /items/{item_id}/outputs — the item's generated outputs (its
/// `outputs/` folder): one entry per generated file — flat pattern DXF,
/// converted STEP, PDF drawing — with the exact source version and inputs it
/// came from, the release that pins it (when its source version was
/// released), and its state:
///
/// * `current` — the stored bytes match the recorded SHA-256, the source
///   version is still the head and the inputs have not changed;
/// * `stale` — the source version is no longer the head, or the inputs the
///   generator saw (the router-layers setting, or a redone conversion's
///   design) changed since; the reason says which. Regenerate to refresh it;
/// * `tampered` — the stored blob no longer hashes to the recorded SHA-256:
///   it changed outside the PDM and is not served as a verified file;
/// * `unavailable` — the blob could not be read at all.
///
/// Each flat pattern also carries `in_use`: true when its bytes are the
/// item's current flat pattern (the sheet-metal spec's), so several current
/// rows never leave the reader guessing which one the item resolves to.
///
/// Entries with `origin: "uploaded"` were attached by hand, never generated;
/// they carry no verified-generated claim.
pub async fn list_item_outputs(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let item = owned_item(&state, org, item_id).await?;
    let outputs = pdm_db::list_item_outputs(&state.pool, org, item_id).await?;
    // What "current" is measured against: the head version and the inputs a
    // generator would see today.
    let head = match pdm_db::get_file(&state.pool, item_id).await? {
        Some(file) => pdm_db::get_head_version(&state.pool, file.id).await?,
        None => None,
    };
    let org_defaults = pdm_db::get_org_nest_defaults(&state.pool, org).await?;
    // The same two sources the worker's generation reads, through the same
    // helpers it uses (pdm_core), so the check and the generator cannot drift
    // apart. The server runs the worker in-process, so both see the same
    // environment.
    let env_router_layers =
        pdm_core::env_flag_set(std::env::var("PDM_ROUTER_LAYERS").ok().as_deref());
    let router_layers_now =
        pdm_core::router_layers_enabled(env_router_layers, org_defaults.as_ref());
    // The worker records the effective flag: on for an Onshape router part
    // even when the org setting is off. Compare against that same value.
    let onshape_router = pdm_db::is_onshape_router_part(&state.pool, org, item_id).await?;
    let effective_router_layers = onshape_router || router_layers_now;
    // Which flat pattern the item actually carries today: the sheet-metal
    // spec's `flat_pattern_sha` is what the item's flat-pattern flows resolve
    // to, so the row whose bytes are that pattern is marked in use — several
    // "current" rows never leave the reader guessing which one it is.
    let current_flat = pdm_db::get_item_sheet_metal(&state.pool, org, item_id)
        .await?
        .and_then(|s| s.flat_pattern_sha);
    // The source versions' labels and the releases that pin them.
    let mut versions = std::collections::HashMap::new();
    let mut releases = std::collections::HashMap::new();
    // The release of each row with a release PDF: its label and kind.
    let mut revisions = std::collections::HashMap::new();
    for rev in pdm_db::list_revisions(&state.pool, item_id).await? {
        releases.insert(rev.version_id, rev.label.clone());
        revisions.insert(rev.id, (rev.label, rev.kind));
    }
    let mut rows = Vec::with_capacity(outputs.len());
    for o in &outputs {
        if !versions.contains_key(&o.source_version_id)
            && let Ok(Some(v)) = pdm_db::get_version(&state.pool, o.source_version_id).await
        {
            versions.insert(o.source_version_id, v);
        }
        let source = versions.get(&o.source_version_id);
        // Tamper detection: re-hash the stored bytes against the record.
        let (state, reason) = match state.store.verify_by_sha(&o.sha256).await {
            Ok(()) => {
                let mut reasons = Vec::new();
                // A release PDF belongs to its release, so a newer head never makes it stale.
                match (head.as_ref(), source) {
                    (Some(h), Some(s))
                        if h.id != o.source_version_id && o.revision_id.is_none() =>
                    {
                        reasons.push(format!(
                            "generated from v{}; v{} is the head version",
                            s.seq, h.seq
                        ))
                    }
                    _ => {}
                }
                if o.kind == pdm_core::ItemOutput::KIND_FLAT_PATTERN_DXF {
                    let recorded = o.inputs.get("router_layers").and_then(|v| v.as_bool());
                    if let Some(recorded) = recorded
                        && recorded != effective_router_layers
                    {
                        reasons.push(
                            "the router-layers setting changed since this was generated".into(),
                        );
                    }
                    // A redone conversion replaces the version's .sc artifact
                    // without creating a version, so the head check alone
                    // would miss it: compare the design the generator saw
                    // with the design this version carries now.
                    if o.inputs.get("design_source").and_then(|v| v.as_str()) == Some("converted")
                        && let Some(recorded) =
                            o.inputs.get("design_sha256").and_then(|v| v.as_str())
                        && let Ok(artifact) =
                            pdm_db::get_solidcraft_artifact(&state.pool, o.source_version_id).await
                        && let Some(current) = artifact.sha256
                        && current != recorded
                    {
                        reasons.push(
                            "the design file changed since this was generated (the conversion \
                             was redone)"
                                .into(),
                        );
                    }
                }
                if reasons.is_empty() {
                    ("current".to_string(), None)
                } else {
                    ("stale".to_string(), Some(reasons.join("; ")))
                }
            }
            Err(pdm_storage::StorageError::IntegrityMismatch { .. }) => (
                "tampered".to_string(),
                Some(
                    "the stored file no longer matches its recorded SHA-256: it changed \
                     outside the PDM and must be regenerated"
                        .into(),
                ),
            ),
            Err(e) => (
                "unavailable".to_string(),
                Some(format!("the stored file could not be read: {e}")),
            ),
        };
        // The release of a release PDF, and the drawing it shows.
        let release = o.revision_id.map(|rid| {
            let (label, kind) = revisions.get(&rid).cloned().unwrap_or_default();
            serde_json::json!({ "id": rid, "label": label, "kind": kind })
        });
        let drawing_name = o
            .inputs
            .get("drawing")
            .and_then(|d| d.get("name"))
            .and_then(|n| n.as_str());
        // SolidCraft rebuilt the design of this flat pattern with another body shape. The PDM
        // shows its texts and does not refuse anything.
        let (rebuilt_differently, rebuilt_bodies) = pdm_core::rebuilt_texts(&o.inputs);
        rows.push(serde_json::json!({
            "id": o.id,
            "kind": o.kind,
            "kind_label": pdm_core::ItemOutput::kind_label(&o.kind),
            "sha256": o.sha256,
            "size_bytes": o.size_bytes,
            "source_version_id": o.source_version_id,
            "source_version_seq": source.map(|v| v.seq),
            "origin": o.origin,
            "generator": o.generator,
            "inputs": o.inputs,
            "rebuilt_differently": rebuilt_differently,
            "rebuilt_bodies": rebuilt_bodies,
            "state": state,
            "state_reason": reason,
            "release": release,
            "drawing": o.drawing,
            "drawing_name": drawing_name,
            "in_use": o.kind == pdm_core::ItemOutput::KIND_FLAT_PATTERN_DXF
                && current_flat.as_deref() == Some(o.sha256.as_str()),
            "pinned_release": releases.get(&o.source_version_id),
            "created_at": o.created_at,
        }));
    }
    Ok(serde_json::json!({
        "item_id": item_id,
        "part_number": item.part_number,
        "head_version_seq": head.as_ref().map(|h| h.seq),
        "outputs": rows,
    })
    .into())
}

/// The verified bytes of one recorded output. The bytes are checked against the recorded
/// SHA-256: an output whose blob changed outside the PDM is refused (409) instead of being
/// served as if it were the verified generated file, and one whose blob is gone answers 404.
/// The bytes are read once: the same read verifies them against the record and returns them.
pub(crate) async fn read_verified_output(
    state: &AppState,
    out: &pdm_core::ItemOutput,
) -> Result<Vec<u8>, AppError> {
    // A recorded output whose blob is gone is not found: say so instead of
    // failing with a storage error.
    if !state.store.exists(&out.sha256).await {
        return Err(AppError(PdmError::NotFound(format!(
            "output {} is recorded, but its stored file is missing",
            out.id
        ))));
    }
    state
        .store
        .get_verified_by_sha(&out.sha256)
        .await
        .map_err(|e| match e {
            // A release PDF is never made again, so the fix is the file from a backup.
            pdm_storage::StorageError::IntegrityMismatch { .. } if out.revision_id.is_some() => {
                AppError(PdmError::Conflict(
                    "this release PDF was changed outside the PDM (it no longer matches its \
                     recorded SHA-256). Restore the stored file from a backup."
                        .into(),
                ))
            }
            pdm_storage::StorageError::IntegrityMismatch { .. } => AppError(PdmError::Conflict(
                "this output was modified outside the PDM (it no longer matches its recorded \
                 SHA-256); regenerate it"
                    .into(),
            )),
            other => AppError(PdmError::Storage(other.to_string())),
        })
}

/// GET /items/{item_id}/outputs/{output_id} — download one recorded output.
/// The stored bytes are checked against the recorded SHA-256 first (see
/// [`read_verified_output`]).
pub async fn download_item_output(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, output_id)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let item = owned_item(&state, org, item_id).await?;
    let out = pdm_db::get_item_output(&state.pool, org, output_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("output {output_id}"))))?;
    if out.item_id != item_id {
        return Err(AppError(PdmError::NotFound(format!(
            "output {output_id} is not on item {item_id}"
        ))));
    }
    let data = read_verified_output(&state, &out).await?;
    // A release PDF is named for its release and drawing, the others for the part.
    let file_name = match out.revision_id {
        Some(rid) => {
            let label = pdm_db::list_revisions(&state.pool, item_id)
                .await?
                .into_iter()
                .find(|rev| rev.id == rid)
                .map(|rev| rev.label)
                .unwrap_or_default();
            let drawing_name = out
                .inputs
                .get("drawing")
                .and_then(|d| d.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            pdm_core::ItemOutput::release_download_name(&item.part_number, &label, drawing_name)
        }
        None => pdm_core::ItemOutput::download_name(&item.part_number, &out.kind),
    };
    let content_type = match out.kind.as_str() {
        pdm_core::ItemOutput::KIND_FLAT_PATTERN_DXF => "application/dxf",
        pdm_core::ItemOutput::KIND_STEP => "model/step",
        pdm_core::ItemOutput::KIND_PDF => "application/pdf",
        _ => "application/octet-stream",
    };
    axum::http::Response::builder()
        .status(200)
        .header("content-type", content_type)
        .header("content-length", data.len().to_string())
        .header("content-digest", format!("sha-256={}", out.sha256))
        .header(
            "content-disposition",
            format!("attachment; filename=\"{file_name}\""),
        )
        .body(axum::body::Body::from(data))
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))
}

/// POST /items/{item_id}/outputs/regenerate — queue a fresh generation of one
/// output kind for the item's head version. The existing outputs stay: a
/// successful run appends a new recorded output, so an output pinned to an
/// earlier release keeps its own row. A tampered head blob of this kind is
/// reported in `repaired`; the worker replaces that one key after it has the
/// new bytes. The job requires the CAD CLI: with it missing or turned off, the
/// job fails with the reason instead of ending "done" without producing anything.
#[derive(Deserialize)]
pub struct RegenerateOutputReq {
    /// 'flat_pattern_dxf' | 'step' ('pdf' has no generator yet).
    pub kind: String,
}

pub async fn regenerate_item_output(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<RegenerateOutputReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    owned_item(&state, org, item_id).await?;
    let file = pdm_db::get_file(&state.pool, item_id)
        .await?
        .ok_or_else(|| AppError(PdmError::Validation("item has no file yet".into())))?;
    let head = pdm_db::get_head_version(&state.pool, file.id)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::Validation(
                "item has no checked-in version yet".into(),
            ))
        })?;
    // Report the head's tampered generated rows of this kind. The worker
    // rewrites only the key it is about to store, and only after it has the
    // new bytes, so a historical or shared hash is left alone and a failed
    // job does not drop the file.
    let mut repaired = Vec::new();
    if body.kind == pdm_core::ItemOutput::KIND_FLAT_PATTERN_DXF
        || body.kind == pdm_core::ItemOutput::KIND_STEP
    {
        for o in pdm_db::list_item_outputs(&state.pool, org, item_id).await? {
            if o.kind != body.kind || o.origin != "generated" || o.source_version_id != head.id {
                continue;
            }
            if let Err(pdm_storage::StorageError::IntegrityMismatch { .. }) =
                state.store.verify_by_sha(&o.sha256).await
            {
                repaired.push(o.id);
            }
        }
    }
    let payload = serde_json::json!({
        "version_id": head.id,
        "item_id": item_id,
        "filename": file.filename,
        // An explicit regeneration must not end "done" without producing
        // anything: with the CLI missing or turned off, the worker fails the
        // job with the reason instead of skipping it.
        "require_cli": true,
    });
    let job = match body.kind.as_str() {
        pdm_core::ItemOutput::KIND_FLAT_PATTERN_DXF => {
            pdm_db::enqueue_job(&state.pool, org, "sheet.flat-pattern", &payload).await?
        }
        pdm_core::ItemOutput::KIND_STEP => {
            if !pdm_core::is_cad_convert_path(&file.filename) {
                let ext = file
                    .filename
                    .rsplit_once('.')
                    .map(|(_, e)| e.to_lowercase())
                    .unwrap_or_default();
                return Err(AppError(PdmError::Validation(format!(
                    "the head file (.{ext}) does not convert to STEP"
                ))));
            }
            pdm_db::enqueue_job(&state.pool, org, "cad.convert", &payload).await?
        }
        pdm_core::ItemOutput::KIND_PDF => {
            return Err(AppError(PdmError::Validation(
                "no PDF generator is configured yet".into(),
            )));
        }
        other => {
            return Err(AppError(PdmError::Validation(format!(
                "unknown output kind '{other}'"
            ))));
        }
    };
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.output_regenerate",
        "item",
        Some(item_id),
        Some(serde_json::json!({ "kind": body.kind, "repaired": repaired })),
    )
    .await?;
    Ok(
        serde_json::json!({ "job": job, "item_id": item_id, "kind": body.kind, "repaired": repaired })
            .into(),
    )
}

/// The formats `POST /packages` accepts, in the order the manifest lists them.
const PACKAGE_FORMATS: [&str; 4] = ["native", "step", "pdf", "dxf"];

/// The most items one package may hold after assembly expansion — the same
/// limit as the flat-pattern export.
const PACKAGE_MAX_ITEMS: usize = 200;

/// How many levels of references the assembly expansion follows.
const PACKAGE_MAX_DEPTH: usize = 32;

/// Body of `POST /packages`.
#[derive(Deserialize)]
pub struct PackageReq {
    /// The items to package. Duplicates are dropped, the order kept.
    pub items: Vec<Uuid>,
    /// Which formats to include — any of "native", "step", "pdf", "dxf".
    /// Default: the native files.
    #[serde(default)]
    pub formats: Vec<String>,
    /// "latest" (the default) packages each item's head version; "released"
    /// packages each item's latest production release and refuses the whole
    /// package when any item has none.
    #[serde(default)]
    pub version: Option<String>,
    /// Follow the packaged versions' references and package the parts they use
    /// too: an assembly and its children.
    #[serde(default)]
    pub include_children: bool,
}

/// The formats of a package request: validated and deduplicated, in the order
/// they were asked for (the manifest and the ZIP follow that order). An empty
/// list means the native files.
pub(crate) fn package_formats(raw: &[String]) -> Result<Vec<&'static str>, AppError> {
    let mut formats: Vec<&'static str> = Vec::new();
    for name in raw {
        let name = name.trim().to_ascii_lowercase();
        let known = PACKAGE_FORMATS
            .iter()
            .find(|p| **p == name.as_str())
            .copied();
        match known {
            Some(f) => {
                if !formats.contains(&f) {
                    formats.push(f);
                }
            }
            None => {
                return Err(AppError(PdmError::BadRequest(format!(
                    "unknown format '{name}': use native, step, pdf or dxf"
                ))));
            }
        }
    }
    if formats.is_empty() {
        formats.push("native");
    }
    Ok(formats)
}

/// The version policy of a package request: true = released versions only.
pub(crate) fn package_released_only(raw: Option<&str>) -> Result<bool, AppError> {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        None | Some("") | Some("latest") => Ok(false),
        Some("released") => Ok(true),
        Some(other) => Err(AppError(PdmError::BadRequest(format!(
            "unknown version policy '{other}': use latest or released"
        )))),
    }
}

/// A file name made safe for the ZIP: the characters a path cannot hold become
/// underscores, and a name that is empty after that gets a fallback.
pub(crate) fn package_safe_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '\0') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        fallback.to_string()
    } else {
        cleaned.to_string()
    }
}

/// One item's place in a package: the version it is packaged at and how it got
/// in (selected, or pulled in as a child of another packaged version).
struct PackageEntry {
    item_id: Uuid,
    part_number: Option<String>,
    description: Option<String>,
    version: Option<pdm_core::VersionDetail>,
    /// Whether the packaged version is the item's head (the item's current
    /// flat pattern, when it has one, belongs to the head).
    is_head: bool,
    /// The production release label of the packaged version, when it has one.
    revision: Option<String>,
    /// Why the item has no version ("the item has no checked-in version", "no
    /// production release yet"), when it could not be packaged.
    unresolved: Option<String>,
    /// The parent version that references this item, when it came in as a
    /// child of another packaged item.
    via: Option<PackageVia>,
}

/// Why a packaged item is in the package beyond the selection: the parent
/// version that references it. The parent's part number is looked up from the
/// package's own entries when the manifest is written.
#[derive(Clone)]
struct PackageVia {
    item_id: Uuid,
    version_seq: i32,
}

/// SolidCraft's texts of a packaged flat pattern: (all texts, texts about a changed body).
/// Only a generated flat pattern whose texts name a changed body gives them. A hand-attached
/// DXF, a flat pattern with no texts and one with texts about sketches only give none.
pub(crate) fn package_rebuilt_texts(
    origin: &str,
    inputs: &serde_json::Value,
) -> Option<(Vec<String>, Vec<String>)> {
    if origin != "generated" {
        return None;
    }
    let (all, bodies) = pdm_core::rebuilt_texts(inputs);
    if bodies.is_empty() {
        return None;
    }
    Some((all, bodies))
}

/// What became of one format of one packaged item.
enum PackageOutcome {
    /// A file going into the ZIP: its blob, the name it gets and where it came
    /// from (the version itself, or a recorded output row).
    File {
        format: &'static str,
        sha256: String,
        size_bytes: i64,
        name: String,
        output_id: Option<Uuid>,
        origin: Option<String>,
        note: Option<String>,
        /// SolidCraft's texts (all, about a changed body) of a generated flat pattern
        /// that it rebuilt with another shape. None for every other file.
        rebuilt: Option<(Vec<String>, Vec<String>)>,
    },
    /// Generation queued for this format — or already running for this exact
    /// version, reported rather than queued a second time.
    Queued {
        format: &'static str,
        job_id: Uuid,
        note: String,
    },
    /// Nothing to package and nothing queued: the reason says why.
    Missing {
        format: &'static str,
        reason: String,
    },
}

/// The version an item is packaged at under the policy, with its release label
/// and, when there is none, the reason. "latest" takes the head version;
/// "released" takes the version the latest production release pins.
async fn package_pick_version(
    state: &AppState,
    item_id: Uuid,
    released_only: bool,
) -> Result<
    (
        Option<pdm_core::VersionDetail>,
        Option<String>,
        Option<String>,
        bool,
    ),
    AppError,
> {
    let Some(file) = pdm_db::get_file(&state.pool, item_id).await? else {
        return Ok((
            None,
            None,
            Some("the item has no checked-in version".into()),
            false,
        ));
    };
    let versions = pdm_db::list_version_details(&state.pool, file.id).await?;
    let Some(head) = versions.first() else {
        return Ok((
            None,
            None,
            Some("the item has no checked-in version".into()),
            false,
        ));
    };
    let revisions = pdm_db::list_revisions(&state.pool, item_id).await?;
    // list_revisions orders by release time, so the last production row is
    // the newest production release. Preliminary releases do not count: a
    // released-only package ships production releases.
    let production: Vec<&pdm_core::FileRevision> = revisions
        .iter()
        .filter(|r| r.kind == "production")
        .collect();
    let is_head = |v: &pdm_core::VersionDetail| v.id == head.id;
    if released_only {
        let Some(release) = production.last() else {
            return Ok((None, None, Some("no production release yet".into()), false));
        };
        return match versions.iter().find(|v| v.id == release.version_id) {
            Some(v) => Ok((
                Some(v.clone()),
                Some(release.label.clone()),
                None,
                is_head(v),
            )),
            None => Ok((
                None,
                None,
                Some("the release's version is no longer on the item".into()),
                false,
            )),
        };
    }
    // The head version, carrying its release label when the head is released.
    let label = production
        .iter()
        .rfind(|r| r.version_id == head.id)
        .map(|r| r.label.clone());
    Ok((Some(head.clone()), label, None, true))
}

/// Resolve the package's item set: the selected items, then — with
/// `include_children` — the items their packaged versions reference, level by
/// level. Every item appears once; the order is the selection first, then the
/// discovery order. A package holds at most [`PACKAGE_MAX_ITEMS`] items.
async fn package_resolve_items(
    state: &AppState,
    org: Uuid,
    seeds: &[Uuid],
    released_only: bool,
    include_children: bool,
) -> Result<Vec<PackageEntry>, AppError> {
    let mut entries: Vec<PackageEntry> = Vec::new();
    let mut seen: std::collections::HashSet<Uuid> = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<(Uuid, Option<PackageVia>, usize)> =
        std::collections::VecDeque::new();
    for id in seeds {
        if seen.insert(*id) {
            queue.push_back((*id, None, 0));
        }
    }
    while let Some((item_id, via, depth)) = queue.pop_front() {
        let item = pdm_db::get_item(&state.pool, item_id, org).await?;
        let (part_number, description, version, is_head, revision, unresolved) = match item {
            None => (
                None,
                None,
                None,
                false,
                None,
                Some("item not found in this organization".into()),
            ),
            Some(item) => {
                let (version, revision, unresolved, is_head) =
                    package_pick_version(state, item_id, released_only).await?;
                (
                    Some(item.part_number),
                    Some(item.description),
                    version,
                    is_head,
                    revision,
                    unresolved,
                )
            }
        };
        entries.push(PackageEntry {
            item_id,
            part_number,
            description,
            version,
            is_head,
            revision,
            unresolved,
            via,
        });
        if entries.len() > PACKAGE_MAX_ITEMS {
            return Err(AppError(PdmError::BadRequest(format!(
                "the package would hold more than {PACKAGE_MAX_ITEMS} items; narrow the selection \
                 or leave out the assembly children"
            ))));
        }
        // The expansion: the packaged version's references pull in the parts
        // it uses. References point at versions that already exist, so they
        // cannot cycle; the seen set keeps an item in the package once.
        if include_children && let Some(version) = entries.last().and_then(|e| e.version.as_ref()) {
            if depth >= PACKAGE_MAX_DEPTH {
                let (_, total) =
                    pdm_db::version_reference_page(&state.pool, org, version.id, true, 0, 1)
                        .await?;
                if total > 0 {
                    return Err(AppError(PdmError::BadRequest(format!(
                        "the assembly is deeper than {PACKAGE_MAX_DEPTH} levels"
                    ))));
                }
            } else {
                let parent = PackageVia {
                    item_id,
                    version_seq: version.seq,
                };
                let mut offset = 0_i64;
                loop {
                    let (refs, total) = pdm_db::version_reference_page(
                        &state.pool,
                        org,
                        version.id,
                        true,
                        offset,
                        PACKAGE_MAX_ITEMS as i64,
                    )
                    .await?;
                    if refs.is_empty() {
                        break;
                    }
                    for r in refs {
                        if seen.insert(r.item_id) {
                            queue.push_back((r.item_id, Some(parent.clone()), depth + 1));
                        }
                    }
                    offset += PACKAGE_MAX_ITEMS as i64;
                    if offset >= total {
                        break;
                    }
                }
            }
        }
    }
    Ok(entries)
}

/// Why generation cannot run on this server, or `None` when it can: the CAD
/// CLI must be configured and turned on in Settings › System. An unreadable
/// setting reads as on, the way the worker reads it.
async fn package_cli_block(state: &AppState) -> Option<String> {
    let configured = std::env::var("PDM_SOLVECRAFT_CLI")
        .ok()
        .is_some_and(|s| !s.trim().is_empty());
    if !configured {
        return Some("the SolidCraft CLI is not configured (Settings › System)".into());
    }
    match pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::CadCli).await {
        Ok(setting) if !setting.enabled => {
            Some("the SolidCraft CLI is turned off in Settings › System".into())
        }
        Ok(_) | Err(_) => None,
    }
}

/// Why a blob could not be read for a package.
enum BlobRead {
    /// The bytes no longer match the recorded SHA-256: the file changed
    /// outside the PDM. Never packaged as a verified file.
    Tampered,
    /// The blob could not be read at all (gone, or a storage fault).
    Unreadable(String),
}

impl BlobRead {
    /// The reason the manifest reports for this failure.
    fn reason(&self) -> String {
        match self {
            Self::Tampered => "the stored file no longer matches its recorded SHA-256: it \
                               changed outside the PDM, so it is not packaged; regenerate it"
                .into(),
            Self::Unreadable(e) => format!("the stored file could not be read: {e}"),
        }
    }
}

/// Read a blob once per package: verified against its recorded SHA-256 and
/// kept in the request's cache, so a file shared by two items (or by two
/// formats of one item) is read once. Returns the byte count.
async fn read_package_blob(
    state: &AppState,
    bytes: &mut std::collections::HashMap<String, Vec<u8>>,
    sha: &str,
) -> Result<usize, BlobRead> {
    if let Some(data) = bytes.get(sha) {
        return Ok(data.len());
    }
    match state.store.get_verified_by_sha(sha).await {
        Ok(data) => {
            let len = data.len();
            bytes.insert(sha.to_string(), data);
            Ok(len)
        }
        Err(pdm_storage::StorageError::IntegrityMismatch { .. }) => Err(BlobRead::Tampered),
        Err(e) => Err(BlobRead::Unreadable(e.to_string())),
    }
}

/// Queue the generation of one missing output, or report why it cannot be
/// queued: the caller's role, the server's CLI, or a job already running for
/// this exact version (reported, not queued a second time).
#[allow(clippy::too_many_arguments)]
async fn package_queue_generation(
    state: &AppState,
    org: Uuid,
    entry: &PackageEntry,
    version: &pdm_core::VersionDetail,
    format: &'static str,
    job_kind: &str,
    what: &str,
    can_generate: bool,
    cli_block: Option<&str>,
) -> Result<PackageOutcome, AppError> {
    // A job already queued or running for this version: report it instead of
    // queueing the same generation twice (a re-packaged package must not pile
    // up conversions of one version).
    if let Some(job_id) =
        pdm_db::active_job_for_version(&state.pool, org, job_kind, version.id).await?
    {
        return Ok(PackageOutcome::Queued {
            format,
            job_id,
            note: "already running".into(),
        });
    }
    if !can_generate {
        return Ok(PackageOutcome::Missing {
            format,
            reason: format!("no {what} output, and generating one needs the editor role"),
        });
    }
    if let Some(block) = cli_block {
        return Ok(PackageOutcome::Missing {
            format,
            reason: format!("no {what} output; {block}"),
        });
    }
    let payload = serde_json::json!({
        "version_id": version.id,
        "item_id": entry.item_id,
        "filename": version.filename,
        // An explicit generation must not end "done" without producing
        // anything: with the CLI gone by now, the job fails with the reason.
        "require_cli": true,
    });
    let job = pdm_db::enqueue_job(&state.pool, org, job_kind, &payload).await?;
    Ok(PackageOutcome::Queued {
        format,
        job_id: job.id,
        note: "queued".into(),
    })
}

/// Rescale a packaged flat-pattern DXF into the export unit and store the result
/// as its own content-addressed blob, so the manifest can name the file the ZIP
/// actually holds. `None` means the stored file goes in as it is (millimetres,
/// or a file that cannot be read as DXF).
async fn package_dxf_rescaled(
    state: &AppState,
    bytes: &mut std::collections::HashMap<String, Vec<u8>>,
    sha: &str,
    unit: pdm_core::units::LengthUnit,
) -> Result<Option<(String, i64)>, AppError> {
    let Some(data) = bytes.get(sha) else {
        return Ok(None);
    };
    let Some(rescaled) = dxf_rescaled_for_export(data, unit) else {
        return Ok(None);
    };
    let (new_sha, len) = state
        .store
        .put_content_addressed(&rescaled)
        .await
        .map_err(|e| AppError(PdmError::Storage(e.to_string())))?;
    bytes.insert(new_sha.clone(), rescaled);
    Ok(Some((new_sha, len as i64)))
}

/// Resolve one format of one packaged item to a file, a queued generation or
/// a missing output with its reason.
#[allow(clippy::too_many_arguments)]
async fn package_resolve_format(
    state: &AppState,
    org: Uuid,
    entry: &PackageEntry,
    format: &'static str,
    can_generate: bool,
    cli_block: Option<&str>,
    export_unit: pdm_core::units::LengthUnit,
    bytes: &mut std::collections::HashMap<String, Vec<u8>>,
) -> Result<PackageOutcome, AppError> {
    let Some(version) = &entry.version else {
        return Ok(PackageOutcome::Missing {
            format,
            reason: entry
                .unresolved
                .clone()
                .unwrap_or_else(|| "the item has no version to package".into()),
        });
    };
    let part = package_safe_name(entry.part_number.as_deref().unwrap_or("item"), "item");
    let ext = version
        .filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match format {
        "native" => match read_package_blob(state, bytes, &version.sha256).await {
            Ok(_) => Ok(PackageOutcome::File {
                format,
                sha256: version.sha256.clone(),
                size_bytes: version.size_bytes,
                name: package_safe_name(
                    std::path::Path::new(&version.filename)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&part),
                    &part,
                ),
                output_id: None,
                origin: None,
                note: None,
                rebuilt: None,
            }),
            Err(e) => Ok(PackageOutcome::Missing {
                format,
                reason: e.reason(),
            }),
        },
        "step" => {
            // A STEP file is its own STEP: the checked-in bytes go in as they
            // are, and the ZIP writer folds them onto the native file.
            if matches!(ext.as_str(), "step" | "stp") {
                return match read_package_blob(state, bytes, &version.sha256).await {
                    Ok(_) => Ok(PackageOutcome::File {
                        format,
                        sha256: version.sha256.clone(),
                        size_bytes: version.size_bytes,
                        name: format!("{part}.step"),
                        output_id: None,
                        origin: None,
                        note: Some("the checked-in file is already STEP".into()),
                        rebuilt: None,
                    }),
                    Err(e) => Ok(PackageOutcome::Missing {
                        format,
                        reason: e.reason(),
                    }),
                };
            }
            // A recorded conversion of this exact version, newest first: the
            // outputs registry is the provenance view (issue #86). A blob
            // that changed outside the PDM is not used; the next candidate
            // (or the version's own pointer) is tried.
            let outputs = pdm_db::list_item_outputs(&state.pool, org, entry.item_id).await?;
            let mut tampered = false;
            for o in outputs.iter().filter(|o| {
                o.kind == pdm_core::ItemOutput::KIND_STEP && o.source_version_id == version.id
            }) {
                match read_package_blob(state, bytes, &o.sha256).await {
                    Ok(_) => {
                        return Ok(PackageOutcome::File {
                            format,
                            sha256: o.sha256.clone(),
                            size_bytes: o.size_bytes,
                            name: format!("{part}.step"),
                            output_id: Some(o.id),
                            origin: Some(o.origin.clone()),
                            note: None,
                            rebuilt: None,
                        });
                    }
                    Err(BlobRead::Tampered) => tampered = true,
                    Err(BlobRead::Unreadable(_)) => {}
                }
            }
            // The version's own converted-STEP pointer (a check-in from before
            // the outputs registry recorded conversions).
            if let Some(sha) = &version.derived_step_sha256
                && read_package_blob(state, bytes, sha).await.is_ok()
            {
                return Ok(PackageOutcome::File {
                    format,
                    sha256: sha.clone(),
                    size_bytes: version.derived_step_size_bytes.unwrap_or_default(),
                    name: format!("{part}.step"),
                    output_id: None,
                    origin: Some("generated".into()),
                    note: Some("the version's converted STEP".into()),
                    rebuilt: None,
                });
            }
            // A tampered conversion cannot queue its way out: the generator is
            // deterministic, so fresh bytes hash to the same key. The worker
            // replaces that one key only after it has the new bytes.
            if tampered {
                return Ok(PackageOutcome::Missing {
                    format,
                    reason: "the recorded STEP changed outside the PDM (it no longer matches its \
                             recorded SHA-256); regenerate it from the item's Outputs tab"
                        .into(),
                });
            }
            // Nothing recorded: queue a conversion when the file converts and
            // this server may run it, else say why there is no STEP.
            if pdm_core::is_cad_convert_path(&version.filename) {
                return package_queue_generation(
                    state,
                    org,
                    entry,
                    version,
                    format,
                    "cad.convert",
                    "STEP model",
                    can_generate,
                    cli_block,
                )
                .await;
            }
            Ok(PackageOutcome::Missing {
                format,
                reason: format!(
                    "no STEP model: the checked-in file (.{ext}) has no STEP conversion — check \
                     in a convertible CAD file (Inventor, FreeCAD, Rhino, IGES) or attach a STEP"
                ),
            })
        }
        "dxf" => {
            // A recorded flat pattern of this exact version, newest first
            // (generated or hand-attached: both are real flat patterns, and
            // the manifest records which one it is).
            let outputs = pdm_db::list_item_outputs(&state.pool, org, entry.item_id).await?;
            let mut tampered = false;
            for o in outputs.iter().filter(|o| {
                o.kind == pdm_core::ItemOutput::KIND_FLAT_PATTERN_DXF
                    && o.source_version_id == version.id
            }) {
                match read_package_blob(state, bytes, &o.sha256).await {
                    Ok(_) => {
                        // Rescale into the requester's export unit (Settings ›
                        // Units): the rescaled DXF becomes its own blob and the
                        // manifest points at it, still naming the recorded
                        // output. A file that cannot be rescaled goes in as it
                        // is.
                        let rescaled =
                            package_dxf_rescaled(state, bytes, &o.sha256, export_unit).await?;
                        let (sha_out, size_out, note) = match rescaled {
                            Some((sha_new, size_new)) => (
                                sha_new,
                                size_new,
                                Some(format!(
                                    "rescaled to the export unit (in); source flat pattern {}",
                                    o.sha256.get(..12).unwrap_or(&o.sha256)
                                )),
                            ),
                            None => (o.sha256.clone(), o.size_bytes, None),
                        };
                        return Ok(PackageOutcome::File {
                            format,
                            sha256: sha_out,
                            size_bytes: size_out,
                            name: format!("{part}-flat.dxf"),
                            output_id: Some(o.id),
                            origin: Some(o.origin.clone()),
                            note,
                            rebuilt: package_rebuilt_texts(&o.origin, &o.inputs),
                        });
                    }
                    Err(BlobRead::Tampered) => tampered = true,
                    Err(BlobRead::Unreadable(_)) => {}
                }
            }
            // The item's current flat pattern, when the packaged version is
            // the head (the spec's pattern belongs to the current design).
            if entry.is_head
                && let Some(spec) =
                    pdm_db::get_item_sheet_metal(&state.pool, org, entry.item_id).await?
                && let Some(sha) = &spec.flat_pattern_sha
                && let Ok(size) = read_package_blob(state, bytes, sha).await
            {
                let rescaled = package_dxf_rescaled(state, bytes, sha, export_unit).await?;
                let (sha_out, size_out, note) = match rescaled {
                    Some((sha_new, size_new)) => (
                        sha_new,
                        size_new,
                        "the item's current flat pattern, rescaled to the export unit (in)"
                            .to_string(),
                    ),
                    None => (
                        sha.clone(),
                        size as i64,
                        "the item's current flat pattern".to_string(),
                    ),
                };
                return Ok(PackageOutcome::File {
                    format,
                    sha256: sha_out,
                    size_bytes: size_out,
                    name: format!("{part}-flat.dxf"),
                    output_id: None,
                    origin: None,
                    note: Some(note),
                    rebuilt: None,
                });
            }
            if tampered {
                return Ok(PackageOutcome::Missing {
                    format,
                    reason: "the recorded flat pattern changed outside the PDM (it no longer \
                             matches its recorded SHA-256); regenerate it from the item's \
                             Outputs tab"
                        .into(),
                });
            }
            // Nothing recorded: queue a generation when the version has a
            // design to flatten, else say why.
            let design_ready = matches!(
                version.native_format.as_str(),
                "sc" | "solidcraft" | "solvecraft"
            ) || version.derived_solidcraft_sha256.is_some();
            if design_ready {
                return package_queue_generation(
                    state,
                    org,
                    entry,
                    version,
                    format,
                    "sheet.flat-pattern",
                    "flat pattern",
                    can_generate,
                    cli_block,
                )
                .await;
            }
            Ok(PackageOutcome::Missing {
                format,
                reason: format!(
                    "no flat pattern: generation needs a SolidCraft design, and .{ext} has no \
                     converted .sc artifact — run Convert to SolidCraft first, or attach the DXF"
                ),
            })
        }
        "pdf" => {
            // A recorded PDF drawing of this exact version, if there is one.
            // Release PDFs belong to their release, and the package does not take them yet.
            // No generator exists yet, so anything else is reported missing.
            let outputs = pdm_db::list_item_outputs(&state.pool, org, entry.item_id).await?;
            let mut tampered = false;
            for o in outputs.iter().filter(|o| {
                o.kind == pdm_core::ItemOutput::KIND_PDF
                    && o.source_version_id == version.id
                    && o.revision_id.is_none()
            }) {
                match read_package_blob(state, bytes, &o.sha256).await {
                    Ok(_) => {
                        return Ok(PackageOutcome::File {
                            format,
                            sha256: o.sha256.clone(),
                            size_bytes: o.size_bytes,
                            name: format!("{part}.pdf"),
                            output_id: Some(o.id),
                            origin: Some(o.origin.clone()),
                            note: None,
                            rebuilt: None,
                        });
                    }
                    Err(BlobRead::Tampered) => tampered = true,
                    Err(BlobRead::Unreadable(_)) => {}
                }
            }
            if tampered {
                return Ok(PackageOutcome::Missing {
                    format,
                    reason: "the recorded PDF drawing changed outside the PDM (it no longer \
                             matches its recorded SHA-256)"
                        .into(),
                });
            }
            Ok(PackageOutcome::Missing {
                format,
                reason: "no PDF drawing output for this version — no PDF generator is \
                         configured yet"
                    .into(),
            })
        }
        // The formats are validated before resolution, so this arm is not
        // reached; a defensive missing keeps a future format from panicking.
        _ => Ok(PackageOutcome::Missing {
            format,
            reason: "unknown format".to_string(),
        }),
    }
}

/// POST /packages — build one production package: a ZIP of the chosen formats
/// for a list of items (or an assembly and its children), with a manifest
/// naming every file's part number, revision, version and SHA-256.
///
/// The version policy picks what each item is packaged at: `latest` (the
/// default) the head version, `released` the version the item's latest
/// production release pins — and a released-only package refuses the whole
/// request when any item has no released version. `include_children` follows
/// the packaged versions' references and packages the parts they use too.
///
/// A format with nothing to package is generated by the worker when this
/// server may run it (the caller holds the editor role and the CAD CLI is on):
/// the package then answers with what exists and the manifest lists the
/// queued generations, to be in a re-built package once they finish. When it
/// cannot be generated, the manifest reports it missing with the reason. A
/// file whose blob changed outside the PDM is never packaged as verified: it
/// is reported missing until it is regenerated.
pub async fn create_package(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<PackageReq>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    // 1. The request: items, formats and the version policy.
    let formats = package_formats(&body.formats)?;
    let released_only = package_released_only(body.version.as_deref())?;
    let mut seeds: Vec<Uuid> = Vec::new();
    for id in &body.items {
        if !seeds.contains(id) {
            seeds.push(*id);
        }
    }
    if seeds.is_empty() {
        return Err(AppError(PdmError::BadRequest("no items given".into())));
    }
    if seeds.len() > PACKAGE_MAX_ITEMS {
        return Err(AppError(PdmError::BadRequest(format!(
            "at most {PACKAGE_MAX_ITEMS} items per package"
        ))));
    }
    // 2. The item set: the selection, then the assembly children.
    let entries =
        package_resolve_items(&state, org, &seeds, released_only, body.include_children).await?;
    // 3. A released-only package refuses items without a released version.
    if released_only {
        let unreleased: Vec<&PackageEntry> =
            entries.iter().filter(|e| e.version.is_none()).collect();
        if !unreleased.is_empty() {
            let names: Vec<String> = unreleased
                .iter()
                .map(|e| match (&e.part_number, &e.unresolved) {
                    (Some(pn), Some(reason)) => format!("{pn} ({reason})"),
                    (Some(pn), None) => pn.clone(),
                    (None, _) => "an item".to_string(),
                })
                .collect();
            return Err(AppError(PdmError::conflict_because(
                "unreleased_items",
                format!(
                    "released-only package: {} item(s) have no released version: {}",
                    unreleased.len(),
                    names.join(", ")
                ),
            )));
        }
    }
    // 4. Resolve every format of every item. Generating is an editor action:
    // a viewer packages what exists and sees the rest reported missing.
    let can_generate = authed
        .user
        .as_ref()
        .is_some_and(|u| role_level(&u.role) >= role_level("editor"));
    let cli_block = package_cli_block(&state).await;
    // Flat-pattern DXFs are rescaled into the requester's export unit
    // (Settings › Units): their own override where they set one, the
    // organization default otherwise.
    let export_unit = effective_export_unit(&state, &authed).await?;
    let mut bytes: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    let mut all_outcomes: Vec<Vec<PackageOutcome>> = Vec::with_capacity(entries.len());
    for entry in &entries {
        let mut row = Vec::with_capacity(formats.len());
        for format in formats.iter().copied() {
            row.push(
                package_resolve_format(
                    &state,
                    org,
                    entry,
                    format,
                    can_generate,
                    cli_block.as_deref(),
                    export_unit,
                    &mut bytes,
                )
                .await?,
            );
        }
        all_outcomes.push(row);
    }
    // 5. The ZIP: one folder per item, one file per resolved format, the
    // manifest last. A format whose blob is another format's (a STEP file
    // packaged as STEP) folds onto the file already written.
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut used_folders: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut manifest_items: Vec<serde_json::Value> = Vec::new();
    let (mut total_files, mut total_bytes, mut total_queued, mut total_missing) =
        (0usize, 0i64, 0usize, 0usize);
    for (entry, outcomes) in entries.iter().zip(&all_outcomes) {
        let base = entry
            .part_number
            .as_deref()
            .map(|pn| package_safe_name(pn, "item"))
            .unwrap_or_else(|| "item".to_string());
        let mut folder = base.clone();
        if !used_folders.insert(folder.clone()) {
            folder = format!("{base}-{}", entry.item_id);
        }
        let seq = entry.version.as_ref().map(|v| v.seq).unwrap_or(0);
        // The blob sha of each path already written, and the paths taken: one
        // file per blob, and no path ever written twice.
        let mut written: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut files_json: Vec<serde_json::Value> = Vec::new();
        let mut queued_json: Vec<serde_json::Value> = Vec::new();
        let mut missing_json: Vec<serde_json::Value> = Vec::new();
        for outcome in outcomes {
            match outcome {
                PackageOutcome::File {
                    format,
                    sha256,
                    size_bytes,
                    name,
                    output_id,
                    origin,
                    note,
                    rebuilt,
                } => {
                    let (path, is_new) = match written.get(sha256) {
                        // The same bytes under another format: the file
                        // already written, listed once more in the manifest.
                        Some(path) => (path.clone(), false),
                        None => {
                            // A name another file already holds gets a suffix
                            // before its extension, so no file is overwritten.
                            let safe = package_safe_name(name, "file");
                            let mut path = format!("{folder}/v{seq}/{safe}");
                            let mut n = 2;
                            while taken.contains(&path) {
                                let (stem, ext): (String, String) = match safe.rsplit_once('.') {
                                    Some((s, e)) => (s.to_string(), format!(".{e}")),
                                    None => (safe.clone(), String::new()),
                                };
                                path = format!("{folder}/v{seq}/{stem}-{n}{ext}");
                                n += 1;
                            }
                            taken.insert(path.clone());
                            written.insert(sha256.clone(), path.clone());
                            (path, true)
                        }
                    };
                    // The bytes go in the first time the path is reached; the
                    // blob itself was read and verified during resolution.
                    if is_new && let Some(data) = bytes.get(sha256) {
                        let opts = zip::write::FileOptions::<()>::default();
                        zip.start_file(&path, opts)
                            .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
                        std::io::Write::write_all(&mut zip, data)
                            .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
                    }
                    let mut file_json = serde_json::json!({
                        "format": format,
                        "file": path,
                        "sha256": sha256,
                        "size_bytes": size_bytes,
                    });
                    if let Some(id) = output_id {
                        file_json["output_id"] = serde_json::json!(id);
                    }
                    if let Some(origin) = origin {
                        file_json["origin"] = serde_json::json!(origin);
                    }
                    if let Some(note) = note {
                        file_json["note"] = serde_json::json!(note);
                    }
                    if let Some((all, bodies)) = rebuilt {
                        file_json["rebuilt_differently"] = serde_json::json!(all);
                        file_json["rebuilt_bodies"] = serde_json::json!(bodies);
                    }
                    files_json.push(file_json);
                    // One entry per resolved format; a format folded onto
                    // another's file still counts (the manifest lists it).
                    total_files += 1;
                    total_bytes += size_bytes;
                }
                PackageOutcome::Queued {
                    format,
                    job_id,
                    note,
                } => {
                    queued_json.push(serde_json::json!({
                        "format": format,
                        "job_id": job_id,
                        "note": note,
                    }));
                    total_queued += 1;
                }
                PackageOutcome::Missing { format, reason } => {
                    missing_json.push(serde_json::json!({
                        "format": format,
                        "reason": reason,
                    }));
                    total_missing += 1;
                }
            }
        }
        let via_json = entry.via.as_ref().map(|via| {
            let parent_pn = entries
                .iter()
                .find(|e| e.item_id == via.item_id)
                .and_then(|e| e.part_number.clone());
            serde_json::json!({
                "item_id": via.item_id,
                "part_number": parent_pn,
                "version_seq": via.version_seq,
            })
        });
        manifest_items.push(serde_json::json!({
            "item_id": entry.item_id,
            "part_number": entry.part_number,
            "description": entry.description,
            "revision": entry.revision,
            "version_seq": entry.version.as_ref().map(|v| v.seq),
            "version_id": entry.version.as_ref().map(|v| v.id),
            "via": via_json,
            "files": files_json,
            "queued": queued_json,
            "missing": missing_json,
        }));
    }
    let manifest = serde_json::to_vec_pretty(&serde_json::json!({
        "generated_at": chrono::Utc::now(),
        "version_policy": if released_only { "released" } else { "latest" },
        "formats": formats,
        "include_children": body.include_children,
        "totals": {
            "items": entries.len(),
            "files": total_files,
            "bytes": total_bytes,
            "queued": total_queued,
            "missing": total_missing,
        },
        "items": manifest_items,
    }))
    .map_err(|err| AppError(PdmError::Internal(format!("manifest: {err}"))))?;
    let opts = zip::write::FileOptions::<()>::default();
    zip.start_file("manifest.json", opts)
        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
    std::io::Write::write_all(&mut zip, &manifest)
        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
    let zip_bytes = zip
        .finish()
        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?
        .into_inner();
    // 6. The audit trail: a production handoff is traceable.
    if let Some(user) = &authed.user {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "package.created",
            "package",
            None,
            Some(serde_json::json!({
                "items": entries.len(),
                "formats": formats,
                "version": if released_only { "released" } else { "latest" },
                "include_children": body.include_children,
                "files": total_files,
                "bytes": total_bytes,
                "queued": total_queued,
                "missing": total_missing,
            })),
        )
        .await?;
    }
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let summary = format!(
        "items={};files={};queued={};missing={};bytes={}",
        entries.len(),
        total_files,
        total_queued,
        total_missing,
        total_bytes
    );
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/zip")
        .header("content-length", zip_bytes.len().to_string())
        .header(
            "content-disposition",
            format!("attachment; filename=\"package-{stamp}.zip\""),
        )
        .header("x-package-summary", summary)
        .body(axum::body::Body::from(zip_bytes))
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))
}

/// GET /sheet-metal/flat-patterns?items=id1,id2,… — export the flat patterns
/// of several items as a single ZIP (one DXF per part plus a manifest
/// listing what was included and what was missing).
pub async fn export_flat_patterns(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<FlatPatternExportQuery>,
) -> Result<Response, AppError> {
    let org = require_org(&authed);
    let ids: Vec<Uuid> = q
        .items
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse())
        .collect::<Result<Vec<Uuid>, _>>()
        .map_err(|_| {
            AppError(PdmError::BadRequest(
                "items must be comma-separated UUIDs".into(),
            ))
        })?;
    if ids.is_empty() {
        return Err(AppError(PdmError::BadRequest("no items given".into())));
    }
    if ids.len() > 200 {
        return Err(AppError(PdmError::BadRequest(
            "at most 200 items per export".into(),
        )));
    }
    let entries = pdm_db::list_flat_patterns(&state.pool, org, &ids).await?;
    let by_item: std::collections::HashMap<Uuid, _> =
        entries.iter().map(|e| (e.item_id, e)).collect();
    // Every DXF in the ZIP is rescaled into this unit (Settings › Units); the
    // manifest records what each file actually holds.
    let export_unit = effective_export_unit(&state, &authed).await?;

    let mut included = Vec::new();
    let mut missing = Vec::new();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut used_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for id in &ids {
        match by_item.get(id) {
            None => missing.push(serde_json::json!({
                "item_id": id,
                "reason": "item not found in this organization",
            })),
            Some(e) => match e.flat_pattern_sha.clone() {
                None => missing.push(serde_json::json!({
                    "item_id": id,
                    "part_number": e.part_number,
                    "reason": "no flat pattern attached",
                })),
                Some(sha) => {
                    // POST /sheet-metal takes the sha from the client: only this
                    // organization's blobs.
                    if pdm_db::get_blob_by_sha(&state.pool, org, &sha)
                        .await?
                        .is_none()
                    {
                        missing.push(serde_json::json!({
                            "item_id": id,
                            "part_number": e.part_number,
                            "reason": "flat pattern blob not found in this organization",
                        }));
                        continue;
                    }
                    let data = match state.store.get_by_sha(&sha).await {
                        Ok(data) => data,
                        Err(err) => {
                            missing.push(serde_json::json!({
                                "item_id": id,
                                "part_number": e.part_number,
                                "reason": format!("flat pattern blob not found ({err})"),
                            }));
                            continue;
                        }
                    };
                    // Rescale into the export unit; the manifest then records
                    // the rescaled file and names the stored one it came from.
                    let (data, sha_out, size_out, rescaled_note) =
                        match dxf_rescaled_for_export(&data, export_unit) {
                            Some(rescaled) => {
                                use sha2::{Digest, Sha256};
                                let mut h = Sha256::new();
                                h.update(&rescaled);
                                let sha_new = hex::encode(h.finalize());
                                let size_new = rescaled.len() as i64;
                                (
                                    rescaled,
                                    sha_new,
                                    Some(size_new),
                                    Some(serde_json::json!({
                                        "export_units": "in",
                                        "source_sha256": sha,
                                    })),
                                )
                            }
                            None => (data, sha.clone(), e.flat_pattern_size, None),
                        };
                    let safe_part: String = e
                        .part_number
                        .chars()
                        .map(|c| {
                            if matches!(c, '/' | '\\' | ':') {
                                '_'
                            } else {
                                c
                            }
                        })
                        .collect();
                    let mut name = format!("{safe_part}-flat.dxf");
                    while !used_names.insert(name.clone()) {
                        name = format!("{safe_part}-flat-{item}.dxf", item = e.item_id);
                    }
                    let opts = zip::write::FileOptions::<()>::default();
                    zip.start_file(&name, opts)
                        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
                    std::io::Write::write_all(&mut zip, &data)
                        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
                    let mut included_entry = serde_json::json!({
                        "item_id": e.item_id,
                        "part_number": e.part_number,
                        "revision": e.revision,
                        "file": name,
                        "sha256": sha_out,
                        "size_bytes": size_out,
                    });
                    if let (Some(extra), Some(obj)) =
                        (rescaled_note.as_ref(), included_entry.as_object_mut())
                    {
                        if let Some(fields) = extra.as_object() {
                            for (k, v) in fields {
                                obj.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    included.push(included_entry);
                }
            },
        }
    }
    let manifest = serde_json::to_vec_pretty(&serde_json::json!({
        "generated_at": chrono::Utc::now(),
        "included": included,
        "missing": missing,
    }))
    .map_err(|err| AppError(PdmError::Internal(format!("manifest: {err}"))))?;
    let opts = zip::write::FileOptions::<()>::default();
    zip.start_file("manifest.json", opts)
        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
    std::io::Write::write_all(&mut zip, &manifest)
        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?;
    let bytes = zip
        .finish()
        .map_err(|err| AppError(PdmError::Internal(format!("zip: {err}"))))?
        .into_inner();
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "application/zip")
        .header("content-length", bytes.len().to_string())
        .header(
            "content-disposition",
            format!("attachment; filename=\"flat-patterns-{stamp}.zip\""),
        )
        .body(axum::body::Body::from(bytes))
        .map_err(|e| AppError(PdmError::Internal(format!("response build: {e}"))))
}

#[derive(Deserialize)]
pub struct CreateSheetMaterialStandardReq {
    pub material_group: String,
    pub material: String,
    pub thickness_mm: f64,
    pub thickness_gauge: Option<String>,
    pub density_g_cm3: Option<f64>,
    pub min_bend_radius_mm: Option<f64>,
    pub k_factor: Option<f64>,
    pub bend_deduction_mm: Option<f64>,
    pub bend_allowance_mm: Option<f64>,
    pub notes: Option<String>,
}

/// GET /sheet-materials — the org's sheet-metal standards library (seeded
/// from the global catalog on first access). Rows are grouped by material so
/// each material carries its density once and lists its thickness rows.
///
/// `?unit=metric` (default) returns the full catalog; `?unit=saes` (or
/// `imperial`) returns only the rows that carry a US gauge label, i.e. the
/// SAE/imperial sheet set. Every thickness row reports `thickness_mm` and
/// `thickness_in` so the client can render the active unit system.
#[derive(Deserialize)]
pub struct SheetMaterialsQuery {
    pub unit: Option<String>,
}

pub async fn list_sheet_materials(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<SheetMaterialsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let unit = q.unit.as_deref().map(str::trim);
    let is_saes = matches!(
        unit.map(str::to_ascii_lowercase).as_deref(),
        Some("saes") | Some("imperial") | Some("in")
    );
    pdm_db::ensure_sheet_material_standards(&state.pool, org).await?;
    let rows = pdm_db::list_sheet_material_standards(&state.pool, org, unit).await?;
    // Group by (material_group, material): keep first-seen order.
    let thickness_json = |row: &pdm_core::SheetMaterialStandard| {
        serde_json::json!({
            "id": row.id,
            "thickness_mm": row.thickness_mm,
            "thickness_in": row.thickness_mm / 25.4,
            "thickness_gauge": row.thickness_gauge,
            "min_bend_radius_mm": row.min_bend_radius_mm,
            "k_factor": row.k_factor,
            "bend_deduction_mm": row.bend_deduction_mm,
            "bend_allowance_mm": row.bend_allowance_mm,
            "notes": row.notes,
        })
    };
    let mut materials: Vec<serde_json::Value> = Vec::new();
    for row in &rows {
        let entry = materials
            .iter_mut()
            .find(|m| m["material"] == row.material && m["group"] == row.material_group);
        match entry {
            Some(m) => {
                if let Some(arr) = m["thicknesses"].as_array_mut() {
                    arr.push(thickness_json(row));
                }
            }
            None => materials.push(serde_json::json!({
                "group": row.material_group,
                "material": row.material,
                "density_g_cm3": row.density_g_cm3,
                "thicknesses": [ thickness_json(row) ],
            })),
        }
    }
    Ok(serde_json::json!({
        "unit": if is_saes { "saes" } else { "metric" },
        "materials": materials,
    })
    .into())
}

/// POST /sheet-materials — add one standard (material x thickness) to the org.
pub async fn create_sheet_material_standard(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateSheetMaterialStandardReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "editor")?;
    let org = require_org(&authed);
    let row = pdm_db::create_sheet_material_standard(
        &state.pool,
        org,
        &body.material_group,
        &body.material,
        body.thickness_mm,
        body.thickness_gauge.as_deref(),
        body.density_g_cm3,
        body.min_bend_radius_mm,
        body.k_factor,
        body.bend_deduction_mm,
        body.bend_allowance_mm,
        body.notes.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "standard": row }).into())
}
