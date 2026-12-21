//! Org setting: the revision scheme each organization uses for its release labels.
//!
//! The scheme (letters, numbers, numbers-padded or ASME-style) and the preliminary prefix
//! are stored in `organizations.settings->'revision_scheme'`. Any member can read the
//! setting; only admins change it. Changes are audited as `org.revision_scheme_updated`.

use axum::Json;
use axum::extract::{Extension, State};
use serde::Deserialize;

use pdm_core::PdmError;
use pdm_core::revision::RevisionSettings;

use crate::auth::Authed;
use crate::error::AppError;
use crate::routes::{require_admin, require_org};
use crate::state::AppState;

#[derive(Deserialize)]
pub struct RevisionSchemeReq {
    pub scheme: String,
    pub preliminary_prefix: String,
}

fn answer(settings: &RevisionSettings) -> Json<serde_json::Value> {
    Json(settings.to_json())
}

/// GET /settings/revision-scheme — the org's revision scheme and preliminary prefix.
/// Default: letters scheme with "P" prefix.
pub async fn get_revision_scheme(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let settings = pdm_db::get_revision_settings(&state.pool, org).await?;
    Ok(answer(&settings))
}

/// PUT /settings/revision-scheme — set the org's revision scheme and preliminary prefix (admin).
/// Answers with the value the release route will now read.
pub async fn put_revision_scheme(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<RevisionSchemeReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_admin(&authed)?;
    let org = require_org(&authed);
    let settings = RevisionSettings {
        scheme: pdm_core::revision::RevisionScheme::parse(&body.scheme).ok_or_else(|| {
            AppError(PdmError::BadRequest(
                "scheme must be letters, numbers, numbers-padded or asme".into(),
            ))
        })?,
        preliminary_prefix: body.preliminary_prefix,
    };
    let stored = pdm_db::set_revision_settings(&state.pool, org, &settings).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "org.revision_scheme_updated",
        "organization",
        Some(org),
        Some(stored.to_json()),
    )
    .await?;
    Ok(answer(&stored))
}
