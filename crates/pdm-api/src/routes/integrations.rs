//! Onshape integration routes.

use super::common::*;
use super::health::version_info;

#[derive(Deserialize)]
pub struct OnshapeSendReq {
    pub document_id: String,
    pub workspace_id: String,
    pub element_id: String,
    pub element_type: Option<String>,
    pub project_id: Option<Uuid>,
    pub item_id: Option<Uuid>,
    pub part_number: Option<String>,
    pub description: Option<String>,
    pub format: Option<String>,
    pub part_id: Option<String>,
    pub part_name: Option<String>,
    pub source_element_id: Option<String>,
    pub source_document_id: Option<String>,
    pub source_workspace_id: Option<String>,
    pub source_workspace_type: Option<String>,
    pub source_configuration: Option<String>,
    /// "Send as router part": also queue the SolidCraft conversion → flat-pattern
    /// DXF chain (see [`crate::onshape::SendReq::router`]).
    pub router: Option<bool>,
}

/// POST /integrations/onshape/send — export the Onshape element and check it into PDM.
pub async fn onshape_send(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<OnshapeSendReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_role(&authed, "editor")?.clone();
    let org = require_org(&authed);
    if body.document_id.trim().is_empty() || body.element_id.trim().is_empty() {
        return Err(AppError(PdmError::Validation(
            "document_id and element_id are required".into(),
        )));
    }
    let settings = crate::onshape::OnshapeSettings::from_json(
        &pdm_db::get_onshape_settings(&state.pool, org).await?,
    );
    let result = crate::onshape::send_to_pdm(
        &state,
        org,
        user.id,
        &settings,
        crate::onshape::SendReq {
            document_id: body.document_id.trim().to_string(),
            workspace_id: body.workspace_id.trim().to_string(),
            element_id: body.element_id.trim().to_string(),
            element_type: body.element_type.unwrap_or_else(|| "partstudio".into()),
            project_id: body.project_id.or(settings.default_project_id),
            item_id: body.item_id,
            part_number: body.part_number.or_else(|| body.part_name.clone()),
            description: body.description.or_else(|| body.part_name.clone()),
            format: body.format.unwrap_or_else(|| "STEP".into()),
            part_id: body.part_id,
            part_name: body.part_name,
            source_element_id: body.source_element_id,
            source_document_id: body.source_document_id,
            source_workspace_id: body.source_workspace_id,
            source_workspace_type: body.source_workspace_type,
            source_configuration: body.source_configuration,
            router: body.router.unwrap_or(false),
        },
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "onshape.send",
        "item",
        result
            .get("item_id")
            .and_then(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok())),
        Some(result.clone()),
    )
    .await?;
    Ok(result.into())
}

#[derive(serde::Deserialize)]
pub struct OnshapeImportReq {
    pub url: String,
    pub name: Option<String>,
    pub part_number: Option<String>,
}

/// One Onshape Part Studio link, in the shapes Onshape share links and the PDM
/// picker produce:
/// `https://cad.onshape.com/documents/<doc>/w/<ws>/e/<element>` or the
/// immutable `.../v/<version>/e/<element>` variant. Returns
/// `(document_id, "w" or "v", workspace or version id, element_id)`.
pub(crate) fn parse_onshape_part_studio_url(
    url: &str,
) -> Result<(String, String, String, String), PdmError> {
    fn is_onshape_id(s: &str) -> bool {
        s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit())
    }
    let rest = url
        .trim()
        .strip_prefix("https://")
        .ok_or_else(|| PdmError::BadRequest("Onshape URL must start with https://".into()))?;
    let seg: Vec<&str> = rest.split('/').collect();
    let host_ok = seg
        .first()
        .is_some_and(|h| matches!(*h, "cad.onshape.com" | "onshape.com"));
    let valid = match seg.as_slice() {
        [_, "documents", doc, "w", ws, "e", el, ..]
            if host_ok && is_onshape_id(doc) && is_onshape_id(ws) && is_onshape_id(el) =>
        {
            Some((
                doc.to_string(),
                "w".to_string(),
                ws.to_string(),
                el.to_string(),
            ))
        }
        [_, "documents", doc, "v", ver, "e", el, ..]
            if host_ok && is_onshape_id(doc) && is_onshape_id(ver) && is_onshape_id(el) =>
        {
            Some((
                doc.to_string(),
                "v".to_string(),
                ver.to_string(),
                el.to_string(),
            ))
        }
        _ => None,
    };
    valid.ok_or_else(|| {
        PdmError::BadRequest("use a Part Studio link like https://cad.onshape.com/documents/<id>/w/<workspace>/e/<element>".into())
    })
}

/// POST /projects/{project_id}/onshape-import — import one Onshape Part Studio
/// into the project: the worker's `onshape.import` job fetches the offline
/// `.onshape-bundle` (Dutchman's Onshape reader, the org's channel must
/// reference a build that carries it) and checks it in as a version; the usual
/// `cad.solidcraft` conversion then follows. Re-imports land on the item
/// already tied to that document element.
pub async fn onshape_import_request(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(project_id): Path<Uuid>,
    Json(body): Json<OnshapeImportReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_user(&authed)?.clone();
    let org = require_org(&authed);
    require_role(&authed, "editor")?;
    // A tool turned off in Settings › System refuses the import first: the
    // server never downloads Dutchman for it, and the bundle reader lives in
    // it. (Checked before the Onshape keys and URL: it is the server's state,
    // not the request's.)
    let tool = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::Dutchman).await?;
    if !tool.enabled {
        return Err(AppError(PdmError::BadRequest(
            "Dutchman is turned off in Settings › System — the Onshape bundle import needs it"
                .into(),
        )));
    }
    let (doc, ws_seg, ws, element) = parse_onshape_part_studio_url(&body.url).map_err(AppError)?;
    let settings = crate::onshape::OnshapeSettings::from_json(
        &pdm_db::get_onshape_settings(&state.pool, org).await?,
    );
    if !settings.configured() {
        return Err(AppError(PdmError::BadRequest(
            "Onshape API keys are not configured — set them in Settings".into(),
        )));
    }
    let has_dutchman = std::env::var(pdm_update::DUTCHMAN_CLI_ENV)
        .is_ok_and(|p| !p.trim().is_empty())
        || !pdm_update::dutchman_update_disabled();
    if !has_dutchman {
        return Err(AppError(PdmError::BadRequest(
            "Dutchman is not available (no PDM_DUTCHMAN_CLI set, and PDM_DUTCHMAN_UPDATE=0)".into(),
        )));
    }
    // A tool turned off in Settings › System refuses the import: the server
    // never downloads Dutchman for it, and the bundle reader lives in it.
    let tool = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::Dutchman).await?;
    if !tool.enabled {
        return Err(AppError(PdmError::BadRequest(
            "Dutchman is turned off in Settings › System — the Onshape bundle import needs it"
                .into(),
        )));
    }
    pdm_db::get_project(&state.pool, project_id, org)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("project {project_id}"))))?;
    // A Part Studio with several parts imports each part as its own item
    // through the per-part STEP route, not as one bundle item.
    if ws_seg == "w"
        && let Ok(picker) = crate::onshape::picker(&state, org, &doc, &ws).await
        && let Some(parts) = picker
            .get("elements")
            .and_then(serde_json::Value::as_array)
            .and_then(|els| {
                els.iter()
                    .find(|el| {
                        el.get("id").and_then(serde_json::Value::as_str) == Some(element.as_str())
                    })
                    .and_then(|el| el.get("parts"))
                    .and_then(serde_json::Value::as_array)
            })
        && parts.len() > 1
    {
        let mut imported = Vec::new();
        let mut errors = Vec::new();
        for part in parts {
            let (Some(part_id), Some(part_name)) = (
                part.get("id").and_then(serde_json::Value::as_str),
                part.get("name").and_then(serde_json::Value::as_str),
            ) else {
                continue;
            };
            let existing =
                pdm_db::find_item_by_onshape(&state.pool, org, &doc, &element, Some(part_id))
                    .await
                    .ok()
                    .flatten();
            if existing
                .as_ref()
                .is_some_and(|e| e.project_id != project_id)
            {
                errors.push(format!("{part_name}: already in another project"));
                continue;
            }
            let req = crate::onshape::SendReq {
                document_id: doc.clone(),
                workspace_id: ws.clone(),
                element_id: element.clone(),
                element_type: "partstudio".into(),
                project_id: Some(project_id),
                item_id: existing.map(|i| i.id),
                part_number: None,
                description: Some(part_name.to_string()),
                format: "STEP".into(),
                part_id: Some(part_id.to_string()),
                part_name: None,
                source_element_id: None,
                source_document_id: None,
                source_workspace_id: None,
                source_workspace_type: None,
                source_configuration: None,
                router: false,
            };
            match crate::onshape::send_to_pdm(&state, org, user.id, &settings, req).await {
                Ok(_) => imported.push(part_name.to_string()),
                Err(e) => errors.push(format!("{part_name}: {e}")),
            }
        }
        return Ok(serde_json::json!({
            "split": true,
            "imported": imported,
            "errors": errors,
        })
        .into());
    }
    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let item = match pdm_db::find_item_by_onshape(&state.pool, org, &doc, &element, None).await? {
        Some(existing) => {
            if existing.project_id != project_id {
                return Err(AppError(PdmError::Conflict(
                    "This Onshape Part Studio is already linked to an item in another project"
                        .into(),
                )));
            }
            existing
        }
        None => {
            let classification = "BE";
            let prefixes = pdm_db::list_part_number_prefixes(&state.pool, org).await?;
            let prefix = pdm_core::prefix_for_category(&prefixes, classification);
            let part_number = body
                .part_number
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or(name.clone())
                .unwrap_or_else(|| {
                    // The auto part number is filled in below; a placeholder
                    // cannot be returned from this sync arm.
                    String::new()
                });
            let part_number = if part_number.is_empty() {
                let seq = pdm_db::next_part_number(&state.pool, org, &prefix).await?;
                pdm_core::generate_part_number(&prefix, seq)
            } else {
                part_number
            };
            let description = name
                .clone()
                .unwrap_or_else(|| format!("Onshape {doc}/{element}"));
            pdm_db::create_item(
                &state.pool,
                org,
                project_id,
                None,
                &part_number,
                &description,
                classification,
                Some(user.id),
            )
            .await?
        }
    };
    let _ = pdm_db::upsert_property(
        &state.pool,
        org,
        item.id,
        "onshape.document_id",
        "string",
        &serde_json::json!(doc),
    )
    .await;
    let _ = pdm_db::upsert_property(
        &state.pool,
        org,
        item.id,
        "onshape.element_id",
        "string",
        &serde_json::json!(element),
    )
    .await;
    let payload = serde_json::json!({
        "item_id": item.id,
        "url": body.url.trim(),
        "author_id": user.id,
    });
    let job = pdm_db::enqueue_job(&state.pool, org, "onshape.import", &payload).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "project.onshape_import",
        "item",
        Some(item.id),
        Some(serde_json::json!({ "url": body.url.trim(), "project_id": project_id, "job_id": job.id })),
    )
    .await?;
    Ok(serde_json::json!({ "item": item, "job": job }).into())
}

/// GET /integrations/onshape/config — what a CAD user needs to one-click send (no secrets).
pub async fn onshape_config(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let settings = crate::onshape::OnshapeSettings::from_json(
        &pdm_db::get_onshape_settings(&state.pool, org).await?,
    );
    Ok(serde_json::json!({
      "configured": settings.configured(),
      "default_project_id": settings.default_project_id,
      "app_url": "/static/onshape.html",
      "build": version_info().get("build").cloned().unwrap_or(serde_json::Value::Null),
    })
    .into())
}

pub async fn onshape_preview(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<crate::onshape::PreviewQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_user(&authed)?;
    Ok(crate::onshape::preview(&state, require_org(&authed), &q)
        .await?
        .into())
}

/// GET /integrations/onshape/picker — the document's tabs + Part Studio bodies.
pub async fn onshape_picker(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<OnshapePickerQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let _user = require_user(&authed)?;
    let org = require_org(&authed);
    let result = crate::onshape::picker(&state, org, &q.document_id, &q.workspace_id).await?;
    Ok(result.into())
}

#[derive(Deserialize)]
pub struct OnshapePickerQuery {
    pub document_id: String,
    pub workspace_id: String,
}

/// GET /integrations/onshape/lookup — the PDM item already tied to this Onshape tab.
pub async fn onshape_lookup(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<OnshapeLookupQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let item = pdm_db::find_item_by_onshape(
        &state.pool,
        org,
        &q.document_id,
        &q.element_id,
        q.part_id.as_deref(),
    )
    .await?;
    Ok(serde_json::json!({ "item": item }).into())
}

#[derive(Deserialize)]
pub struct OnshapeLookupQuery {
    pub document_id: String,
    pub element_id: String,
    pub part_id: Option<String>,
}
