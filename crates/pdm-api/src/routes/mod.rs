//! HTTP routes, split by domain. Each domain module holds its handlers and
//! helpers; this module holds only shared helpers, the prelude every domain
//! module imports, and `api_router()` as pure wiring.

use common::*;

mod auth;
mod catalog;
mod files;
mod health;
mod integrations;
mod jobs;
mod me;
mod mfg;
mod nesting;
mod outputs;
mod search;
mod settings;
mod users;

/// Prelude imported by every domain module (`use super::common::*;`).
pub(crate) mod common {
    pub(crate) use axum::extract::{Extension, Path, Query, State};
    pub(crate) use axum::http::{HeaderMap, StatusCode};
    pub(crate) use axum::response::{IntoResponse, Response};
    pub(crate) use axum::routing::{delete, get, patch, post, put};
    pub(crate) use axum::{Json, Router};
    pub(crate) use bytes::Bytes;
    pub(crate) use chrono::{DateTime, Utc};
    pub(crate) use pdm_core::{PdmError, User};
    pub(crate) use serde::Deserialize;
    pub(crate) use tokio::process::Command;
    pub(crate) use uuid::Uuid;

    pub(crate) use crate::auth::{Authed, require_user};
    pub(crate) use crate::design_link;
    pub(crate) use crate::erp_writeback;
    pub(crate) use crate::error::AppError;
    pub(crate) use crate::handoff;
    pub(crate) use crate::oidc_routes;
    pub(crate) use crate::release_messages;
    pub(crate) use crate::releases;
    pub(crate) use crate::state::AppState;

    pub(crate) use super::{
        ListQuery, include_archived_flag, require_admin, require_org, require_role, role_level,
    };
}

pub use health::version_info;
#[cfg(test)]
pub(crate) use integrations::OnshapeSendReq;
#[cfg(test)]
pub(crate) use jobs::cam_pools;
pub(crate) use outputs::read_verified_output;
#[cfg(test)]
pub(crate) use outputs::{
    package_formats, package_rebuilt_texts, package_released_only, package_safe_name,
};
pub(crate) use users::scim_relink_after_change;

/// Query params on the listing routes: opt in to archived rows with
/// `?include_archived=true`.
#[derive(Deserialize)]
pub struct ListQuery {
    pub include_archived: Option<bool>,
}

pub(crate) fn include_archived_flag(v: Option<bool>) -> bool {
    v.unwrap_or(false)
}

pub(crate) fn require_org(authed: &Authed) -> Uuid {
    authed.org_id
}

/// Org-admin only. Returns a forbidden error when the caller isn't an admin.
pub(crate) fn require_admin(authed: &Authed) -> Result<&User, AppError> {
    let user = require_user(authed)?;
    if user.role != "admin" {
        return Err(AppError(PdmError::Forbidden("admin only".into())));
    }
    Ok(user)
}

/// Roles in rank order: each may do everything the ones before it may. Operators record what
/// happens on the shop floor (production and print job status, inspections); editors change
/// the vault, libraries and manufacturing records; admins manage users and settings.
const ROLE_LEVEL: &[(&str, u8)] = &[("viewer", 0), ("operator", 1), ("editor", 2), ("admin", 3)];

pub(crate) fn role_level(role: &str) -> u8 {
    ROLE_LEVEL
        .iter()
        .find(|(r, _)| *r == role)
        .map(|(_, l)| *l)
        .unwrap_or(0)
}

pub(crate) fn require_role<'a>(
    authed: &'a Authed,
    min_role: &str,
) -> Result<&'a pdm_core::User, AppError> {
    let user = require_user(authed)?;
    let min = role_level(min_role);
    if role_level(&user.role) < min {
        return Err(AppError(PdmError::Forbidden(format!(
            "requires role '{}' but user has '{}'",
            min_role, user.role
        ))));
    }
    Ok(user)
}

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/healthz", get(health::healthz))
        .route("/readyz", get(health::readyz))
        .route("/version", get(health::version))
        .route("/capabilities", get(health::capabilities))
        .route("/system-info", get(health::system_info))
        .route(
            "/public/design/{version_id}/{filename}",
            get(files::public_design_download),
        )
        .route("/me", get(me::me))
        .route(
            "/me/settings",
            get(me::client_settings_get).put(me::client_settings_put),
        )
        .route("/me/password", post(me::change_own_password))
        .route("/me/menu", crate::menu::method_router())
        .route(
            "/settings/gpu-policy",
            get(settings::get_gpu_policy).put(settings::put_gpu_policy),
        )
        .route(
            "/settings/worker-limits",
            get(settings::get_worker_limits).put(settings::put_worker_limits),
        )
        .route(
            "/settings/reading-font",
            crate::reading_font::method_router(),
        )
        .route("/settings/units", crate::units::method_router())
        .route("/me/units", crate::units::me_router())
        .route(
            "/settings/preview-style",
            get(settings::get_preview_style).put(settings::put_preview_style),
        )
        .route(
            "/settings/retention",
            get(settings::get_retention_settings).put(settings::put_retention_settings),
        )
        .route(
            "/settings/retention/prune",
            post(settings::run_retention_prune),
        )
        .route(
            "/settings/release-approval",
            get(crate::release_approval::get_release_approval)
                .put(crate::release_approval::put_release_approval),
        )
        .route(
            "/settings/release-bom",
            get(crate::release_bom_check::get_release_bom_check)
                .put(crate::release_bom_check::put_release_bom_check),
        )
        .route(
            "/settings/release-drawing-pdf",
            get(crate::release_drawing_pdf::get_release_drawing_pdf)
                .put(crate::release_drawing_pdf::put_release_drawing_pdf),
        )
        .route(
            "/settings/release-properties",
            get(crate::release_properties::get_release_properties)
                .put(crate::release_properties::put_release_properties),
        )
        .route(
            "/settings/revision-scheme",
            get(crate::revision_scheme::get_revision_scheme)
                .put(crate::revision_scheme::put_revision_scheme),
        )
        .route("/settings/cad-cli", get(settings::get_cad_cli))
        .route("/settings/cad-cli/update", post(settings::update_cad_cli))
        .route(
            "/settings/dutchman",
            get(settings::get_dutchman).put(settings::save_dutchman),
        )
        .route("/settings/dutchman/update", post(settings::update_dutchman))
        .route(
            "/settings/nest-defaults",
            get(settings::get_nest_defaults).put(settings::save_nest_defaults),
        )
        .route(
            "/settings/solidcraft-web",
            get(settings::get_solidcraft_web),
        )
        .route(
            "/settings/solidcraft-web/update",
            post(settings::update_solidcraft_web),
        )
        .route("/settings/artcraft", get(settings::get_artcraft))
        .route("/settings/artcraft/update", post(settings::update_artcraft))
        // Per-tool install settings (Settings › System): the health::version menu, the
        // Install switch + repo + health::version, an install now, and removing the
        // installed files. Host admins only; the handlers check it too.
        .route(
            "/settings/tools/{tool}/versions",
            get(settings::tool_versions_menu),
        )
        .route(
            "/settings/tools/{tool}/install",
            post(settings::install_tool_now),
        )
        .route(
            "/settings/tools/{tool}/files",
            delete(settings::remove_tool_files),
        )
        .route("/settings/tools/{tool}", put(settings::save_tool_setting))
        .route("/settings/auto-update", put(settings::save_auto_update))
        .route(
            "/settings/pdm-release-repo",
            put(settings::save_pdm_release_repo),
        )
        .route(
            "/settings/mail",
            get(settings::get_mail_settings).put(settings::put_mail_settings),
        )
        .route("/settings/mail/test", post(settings::test_mail_settings))
        .route(
            "/settings/mail/oauth",
            delete(crate::mail_oauth_routes::disconnect),
        )
        .route(
            "/settings/mail/oauth/start",
            post(crate::mail_oauth_routes::start),
        )
        .route(
            "/settings/mail/oauth/collect",
            post(crate::mail_oauth_routes::collect),
        )
        .route(
            "/settings/onshape",
            get(settings::get_onshape_settings).put(settings::put_onshape_settings),
        )
        .route(
            "/projects/{project_id}/onshape-import",
            post(integrations::onshape_import_request),
        )
        .route(
            "/integrations/onshape/send",
            post(integrations::onshape_send),
        )
        .route(
            "/integrations/onshape/config",
            get(integrations::onshape_config),
        )
        .route(
            "/integrations/onshape/picker",
            get(integrations::onshape_picker),
        )
        .route(
            "/integrations/onshape/preview",
            get(integrations::onshape_preview),
        )
        .route(
            "/integrations/onshape/lookup",
            get(integrations::onshape_lookup),
        )
        .route(
            "/settings/part-number-prefixes",
            get(users::list_part_number_prefixes).post(users::upsert_part_number_prefix),
        )
        .route(
            "/settings/part-number-prefixes/{category}",
            delete(users::delete_part_number_prefix),
        )
        .route(
            "/projects",
            get(catalog::list_projects).post(catalog::create_project),
        )
        .route(
            "/projects/item-counts",
            get(catalog::list_project_item_counts),
        )
        .route("/projects/lookup", get(catalog::lookup_project))
        .route("/paths/problems", get(catalog::list_name_problems))
        .route(
            "/projects/{project_id}/onshape-folder",
            get(catalog::get_folder_sync).put(catalog::put_folder_sync),
        )
        .route(
            "/projects/{project_id}/onshape-folder/sync",
            post(catalog::start_folder_sync),
        )
        .route(
            "/projects/{project_id}/cover",
            get(catalog::download_project_cover),
        )
        .route(
            "/projects/{project_id}/onshape-folder/sync/end",
            post(catalog::end_folder_sync),
        )
        .route(
            "/projects/{project_id}",
            get(catalog::get_project_handler)
                .patch(catalog::update_project)
                .delete(catalog::delete_project),
        )
        .route(
            "/projects/{project_id}/external-ids/{system}",
            put(catalog::set_external_id).delete(catalog::remove_external_id),
        )
        .route(
            "/projects/{project_id}/releases",
            get(catalog::list_project_releases_handler),
        )
        // The ERP feed (issue #156): the organization's releases, oldest first, and one entry.
        .route("/releases", get(releases::list_releases))
        .route("/releases/{revision_id}", get(releases::get_release))
        .route(
            "/releases/{revision_id}/bom",
            get(releases::get_release_bom),
        )
        .route(
            "/releases/{revision_id}/drawings",
            get(releases::list_release_drawings).post(releases::make_release_drawings),
        )
        .route(
            "/releases/{revision_id}/drawings/{output_id}",
            get(releases::download_release_drawing),
        )
        // The ERP write-back (issue #156 part 3): the item's external IDs and the sync status
        // of each files::release. An editor user or an integration token with `erp.write` writes them.
        .route(
            "/items/{item_id}/external-ids",
            get(erp_writeback::list_item_external_ids),
        )
        .route(
            "/items/{item_id}/external-ids/{system}",
            put(erp_writeback::set_item_external_id).delete(erp_writeback::remove_item_external_id),
        )
        .route(
            "/releases/{revision_id}/sync",
            get(erp_writeback::list_release_sync),
        )
        .route(
            "/releases/{revision_id}/sync/{system}",
            put(erp_writeback::set_release_sync),
        )
        .route(
            "/projects/{project_id}/jobs",
            get(catalog::list_project_jobs_handler),
        )
        .route(
            "/projects/{project_id}/archive",
            patch(catalog::archive_project),
        )
        .route(
            "/projects/{project_id}/unarchive",
            patch(catalog::unarchive_project),
        )
        .route(
            "/projects/{project_id}/restore-as-of",
            post(files::restore_as_of),
        )
        .route(
            "/projects/{project_id}/members",
            get(catalog::list_project_members_handler),
        )
        .route(
            "/projects/{project_id}/members/{user_id}",
            put(catalog::add_project_member_handler).delete(catalog::remove_project_member_handler),
        )
        .route(
            "/projects/{project_id}/main-assembly",
            put(catalog::set_main_assembly),
        )
        .route(
            "/projects/{project_id}/items",
            get(catalog::list_items).post(catalog::create_item),
        )
        .route(
            "/projects/{project_id}/folders",
            get(catalog::list_folders).post(catalog::create_folder),
        )
        .route("/items", get(catalog::list_items_org))
        .route("/items/lookup", get(catalog::lookup_items))
        .route(
            "/items/by-path",
            get(catalog::find_item_by_path).post(catalog::add_item_by_path),
        )
        .route("/items/paths", get(catalog::list_item_paths))
        .route(
            "/items/{item_id}",
            get(catalog::get_item)
                .put(catalog::update_item)
                .delete(catalog::delete_item),
        )
        .route(
            "/items/{item_id}/lifecycle",
            patch(jobs::transition_lifecycle_handler),
        )
        .route("/items/{item_id}/archive", patch(catalog::archive_item))
        .route("/items/{item_id}/unarchive", patch(catalog::unarchive_item))
        .route(
            "/items/{item_id}/checkout",
            post(files::checkout).delete(files::undo_checkout),
        )
        .route("/items/{item_id}/checkin", post(files::checkin))
        // Handoff requests (issue #189): ask the holder to hand a checked-out item over.
        .route("/items/{item_id}/handoff", post(handoff::request_handoff))
        .route("/items/{item_id}/handoffs", get(handoff::list_handoffs))
        .route(
            "/items/{item_id}/handoffs/{request_id}/reply",
            post(handoff::reply_handoff),
        )
        .route(
            "/items/{item_id}/handoffs/{request_id}",
            delete(handoff::cancel_handoff),
        )
        .route("/items/{item_id}/versions", get(files::list_item_versions))
        .route(
            "/items/{item_id}/versions/compare",
            get(files::compare_versions),
        )
        .route("/items/{item_id}/properties", get(files::get_properties))
        .route(
            "/items/{item_id}/properties/{key}",
            put(files::set_property).delete(files::delete_property),
        )
        .route("/items/{item_id}/release", post(files::release))
        .route("/items/{item_id}/revisions", get(files::list_revisions))
        .route("/items/{item_id}/revisions/next", get(files::next_revision))
        .route(
            "/items/{item_id}/revisions/compare",
            get(files::compare_revisions),
        )
        .route(
            "/items/{item_id}/revisions/{label}/blob",
            get(files::download_revision_blob),
        )
        .route("/items/{item_id}/where-used", get(files::item_where_used))
        .route("/items/{item_id}/impact", get(files::item_impact))
        .route("/items/{item_id}/relink", post(files::relink_item))
        .route(
            "/items/{item_id}/documents",
            get(files::list_item_documents).post(files::create_item_document),
        )
        .route(
            "/items/{item_id}/documents/{document_id}",
            delete(files::delete_item_document),
        )
        .route(
            "/items/{item_id}/document-links",
            post(files::link_item_document),
        )
        .route(
            "/items/{item_id}/document-links/{document_id}",
            delete(files::unlink_item_document),
        )
        .route(
            "/items/{item_id}/comments",
            get(files::list_comments).post(files::add_comment),
        )
        .route("/blobs", put(files::upload_blob))
        .route("/versions/{version_id}", get(files::get_version))
        .route("/versions/{version_id}/bom", get(files::get_version_bom))
        .route(
            "/versions/{version_id}/references",
            get(files::get_version_references),
        )
        .route(
            "/versions/{version_id}/release-properties",
            get(crate::release_properties::get_version_release_properties),
        )
        .route(
            "/versions/{version_id}/used-by",
            get(files::get_version_used_by),
        )
        .route(
            "/versions/{version_id}/unresolved-references",
            get(files::get_version_unresolved_references),
        )
        .route(
            "/versions/{version_id}/blob",
            get(files::download_version_blob),
        )
        .route(
            "/versions/{version_id}/model",
            get(files::download_version_model).post(files::request_version_model),
        )
        .route(
            "/versions/{version_id}/derived-step",
            get(files::download_version_derived_step),
        )
        .route(
            "/versions/{version_id}/thumbnail",
            get(files::download_version_thumbnail).put(files::upload_version_thumbnail),
        )
        .route(
            "/items/{item_id}/thumbnail",
            get(files::download_item_thumbnail),
        )
        .route(
            "/versions/{version_id}/solidcraft",
            get(files::solidcraft_conversion_status).post(files::request_solidcraft_conversion),
        )
        .route(
            "/versions/{version_id}/solidcraft/blob",
            get(files::download_solidcraft_artifact),
        )
        .route(
            "/versions/{version_id}/design-link",
            post(files::create_design_link),
        )
        .route(
            "/versions/{version_id}/preview",
            post(files::regenerate_preview),
        )
        .route("/jobs/{id}", get(jobs::get_job_handler))
        .route("/jobs/{id}/cancel", post(jobs::cancel_job_handler))
        .route("/jobs/claim", post(jobs::claim_agent_job_handler))
        .route("/runners/report", post(jobs::report_cam_runner))
        .route("/runners", get(jobs::list_cam_runners))
        .route(
            "/jobs/{id}/progress",
            post(jobs::agent_job_progress_handler),
        )
        .route("/jobs/{id}/finish", post(jobs::finish_agent_job_handler))
        .route("/search", get(search::search))
        .route("/audit", get(search::audit))
        .route("/events/stream", get(crate::events::stream))
        .route("/home", get(search::home))
        .route(
            "/users",
            get(users::list_users_handler).post(users::create_user_handler),
        )
        .route("/scim/status", get(users::scim_status_handler))
        .route("/users/invite", post(users::invite_user_handler))
        .route("/users/{user_id}", put(users::update_user_handler))
        .route(
            "/users/{user_id}/password",
            post(users::set_user_password_handler),
        )
        .route(
            "/users/{user_id}/password-link",
            post(users::create_password_link_handler),
        )
        .route(
            "/users/{user_id}/sign-in-lock",
            delete(users::clear_sign_in_lock_handler),
        )
        .route("/users/{user_id}/tokens", post(users::create_token_handler))
        // Service accounts: the accounts outside systems sign in with (issue #156 part 4).
        .route(
            "/service-accounts",
            get(releases::list_service_accounts).post(releases::create_service_account),
        )
        .route(
            "/service-accounts/{service_account_id}",
            delete(releases::delete_service_account),
        )
        .route(
            "/service-accounts/{service_account_id}/tokens",
            get(releases::list_service_tokens).post(releases::create_service_token),
        )
        .route(
            "/service-accounts/{service_account_id}/tokens/{token_id}",
            delete(releases::delete_service_token),
        )
        // Release messages (issue #156 part 2): the admin endpoints and deliveries.
        .route(
            "/release-messages/endpoints",
            get(release_messages::list_endpoints).post(release_messages::create_endpoint),
        )
        .route(
            "/release-messages/endpoints/{endpoint_id}",
            patch(release_messages::update_endpoint).delete(release_messages::delete_endpoint),
        )
        .route(
            "/release-messages/endpoints/{endpoint_id}/secret",
            post(release_messages::new_endpoint_secret),
        )
        .route(
            "/release-messages/endpoints/{endpoint_id}/test",
            post(release_messages::test_endpoint),
        )
        .route(
            "/release-messages/deliveries",
            get(release_messages::list_deliveries),
        )
        .route(
            "/release-messages/deliveries/{delivery_id}/retry",
            post(release_messages::retry_delivery),
        )
        .route("/users/{user_id}/kind", put(users::set_user_kind_handler))
        .route("/users/{user_id}/sign-in", put(users::set_sign_in_handler))
        .route(
            "/users/{user_id}/sso-link",
            delete(users::remove_sso_link_handler),
        )
        .route(
            "/users/{user_id}/sso-link/confirm",
            post(users::confirm_sso_link_handler),
        )
        .route(
            "/users/{user_id}/host-admin",
            put(users::set_host_admin_handler),
        )
        .route("/host-admins", get(users::list_host_admins_handler))
        .route("/host/vault-check", post(health::host_vault_check))
        .route(
            "/jobs",
            get(jobs::list_jobs_handler).post(jobs::create_agent_job_handler),
        )
        .route(
            "/approvals",
            get(jobs::list_approvals_handler).post(jobs::create_approval_request_handler),
        )
        .route(
            "/approvals/{request_id}/decide",
            post(jobs::decide_approval_handler),
        )
        .route(
            "/machines",
            get(mfg::list_machines).post(mfg::create_machine),
        )
        .route("/tools", get(mfg::list_tools).post(mfg::create_tool))
        .route(
            "/tools/{id}",
            get(mfg::get_tool)
                .put(mfg::update_tool)
                .delete(mfg::delete_tool),
        )
        .route(
            "/tools/{id}/cutting-data",
            get(mfg::list_tool_cutting_data).post(mfg::create_tool_cutting_data),
        )
        .route(
            "/tools/{id}/cutting-data/{cid}",
            put(mfg::update_tool_cutting_data).delete(mfg::delete_tool_cutting_data),
        )
        .route(
            "/tools/{id}/documents",
            get(mfg::list_tool_documents).post(mfg::add_tool_document),
        )
        .route(
            "/tools/{id}/documents/{doc_id}/download",
            get(mfg::download_tool_document),
        )
        .route(
            "/tools/{id}/documents/{doc_id}",
            delete(mfg::delete_tool_document),
        )
        .route(
            "/post-processors",
            get(mfg::list_post_processors).post(mfg::create_post_processor),
        )
        .route(
            "/mfg-setups",
            get(mfg::list_mfg_setups).post(mfg::create_mfg_setup),
        )
        .route(
            "/cam-projects",
            get(mfg::list_cam_projects).post(mfg::create_cam_project),
        )
        .route(
            "/cam-projects/{id}/events",
            get(mfg::list_cam_project_events).post(mfg::create_cam_project_event),
        )
        .route(
            "/nc-programs",
            get(mfg::list_nc_programs).post(mfg::create_nc_program),
        )
        .route("/nc-programs/{id}", get(mfg::get_nc_program))
        .route("/nc-programs/{id}/release", post(mfg::release_nc_program))
        .route("/nc-programs/{id}/withdraw", post(mfg::withdraw_nc_program))
        .route(
            "/nc-programs/{id}/releases",
            get(mfg::list_nc_program_releases),
        )
        .route("/nc-programs/{id}/inputs", get(mfg::list_nc_program_inputs))
        .route("/nc-programs/{id}/file", get(mfg::download_nc_program_file))
        .route("/nc-programs/{id}/pulls", get(mfg::list_nc_program_pulls))
        .route(
            "/nc-programs/{id}/floor-edits",
            get(mfg::list_nc_program_floor_edits).post(mfg::create_nc_program_floor_edit),
        )
        .route(
            "/production-jobs",
            get(mfg::list_production_jobs).post(mfg::create_production_job),
        )
        .route(
            "/production-jobs/{id}/status",
            post(mfg::set_production_job_status),
        )
        .route(
            "/inspections",
            get(mfg::list_inspections).post(mfg::create_inspection),
        )
        .route(
            "/items/{item_id}/manufacturing",
            get(mfg::item_manufacturing),
        )
        .route(
            "/manufacturing/dashboard",
            get(mfg::manufacturing_dashboard),
        )
        .route(
            "/print-jobs",
            get(outputs::list_print_jobs).post(outputs::create_print_job),
        )
        .route(
            "/print-jobs/{id}/status",
            post(outputs::set_print_job_status),
        )
        .route(
            "/sheet-metal",
            get(outputs::list_sheet_metal).post(outputs::create_sheet_metal),
        )
        .route(
            "/sheet-metal/flat-patterns",
            get(outputs::export_flat_patterns),
        )
        .route(
            "/items/{item_id}/sheet-metal",
            get(outputs::item_sheet_metal).post(outputs::save_item_sheet_metal),
        )
        .route(
            "/items/{item_id}/flat-pattern",
            get(outputs::download_item_flat_pattern).post(outputs::upload_item_flat_pattern),
        )
        .route(
            "/items/{item_id}/router-part",
            post(outputs::set_item_router_part),
        )
        .route(
            "/items/{item_id}/flat-pattern/generate",
            post(outputs::generate_item_flat_pattern),
        )
        .route(
            "/items/{item_id}/flat-pattern/preview",
            get(outputs::flat_pattern_preview),
        )
        .route(
            "/items/{item_id}/flat-pattern/layers",
            get(outputs::flat_pattern_layers),
        )
        .route("/items/{item_id}/outputs", get(outputs::list_item_outputs))
        .route(
            "/items/{item_id}/outputs/regenerate",
            post(outputs::regenerate_item_output),
        )
        .route(
            "/items/{item_id}/outputs/{output_id}",
            get(outputs::download_item_output),
        )
        .route("/packages", post(outputs::create_package))
        .route(
            "/sheet-materials",
            get(outputs::list_sheet_materials).post(outputs::create_sheet_material_standard),
        )
        .route("/gcode/parse", post(nesting::parse_gcode_endpoint))
        .route("/laser-nests/validate", post(nesting::validate_laser_nest))
        .route(
            "/laser-nests",
            get(nesting::list_laser_nests).post(nesting::create_laser_nest),
        )
        .route("/laser-nests/{id}", get(nesting::get_laser_nest))
        .route("/laser-nests/{id}/cancel", post(nesting::cancel_laser_nest))
        .route("/laser-nests/{id}/rerun", post(nesting::rerun_laser_nest))
        .route(
            "/laser-nests/{id}/sheets/{index}/dxf",
            get(nesting::download_laser_nest_sheet_dxf),
        )
        .route(
            "/laser-nests/{id}/sheets/{index}/preview",
            get(nesting::download_laser_nest_sheet_preview),
        )
        .route(
            "/laser-nests/{id}/package",
            get(nesting::download_laser_nest_package),
        )
        .route("/auth/login", post(auth::login))
        // First-run setup: the browser makes the organization and the first admin (setup.rs).
        .route("/setup", post(crate::setup::complete))
        .route("/setup/status", get(crate::setup::status))
        .route("/auth/oidc/config", get(oidc_routes::config))
        .route("/auth/oidc/start", post(oidc_routes::start))
        .route("/auth/oidc/callback", get(oidc_routes::callback))
        .route(
            "/auth/oauth/mail/callback",
            get(crate::mail_oauth_routes::callback),
        )
        .route("/auth/oidc/collect", post(oidc_routes::collect))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/device/start", post(auth::device_start))
        .route("/auth/device/token", post(auth::device_token))
        .route("/auth/device/{user_code}", get(auth::device_show))
        .route(
            "/auth/device/{user_code}/approve",
            post(auth::device_approve),
        )
        .route("/auth/device/{user_code}/deny", post(auth::device_deny))
        .route("/me/tokens", get(me::my_tokens))
        .route("/me/tokens/{token_id}", delete(me::revoke_my_token))
        .route(
            "/auth/password-link/check",
            post(users::password_link_check),
        )
        .route("/auth/password-link", post(users::password_link_use))
}

#[cfg(test)]
mod tests {
    use super::health::{capability_features, version_info};
    use super::integrations::parse_onshape_part_studio_url;
    use super::jobs::{
        AGENT_JOB_JSON_MAX_BYTES, check_agent_json_object, check_agent_kind, check_agent_kinds,
        check_agent_lease, check_agent_pool, check_agent_progress,
    };
    use super::settings::release_kind;
    use serde::Deserialize;

    #[test]
    fn onshape_part_studio_url_parsing() {
        const DOC: &str = "0f3ca7ede7ca9aebc175ccaf";
        const ELEM: &str = "de5d16d475ff6db2d0a55436";
        let parsed = parse_onshape_part_studio_url(
            "https://cad.onshape.com/documents/0f3ca7ede7ca9aebc175ccaf/w/857a2d7bfb309c433ed57d15/e/de5d16d475ff6db2d0a55436",
        );
        assert!(
            matches!(&parsed, Ok((d, seg, _, e)) if d.as_str() == DOC && seg.as_str() == "w" && e.as_str() == ELEM),
            "workspace link: {parsed:?}"
        );
        // The immutable version-pinned variant is accepted too.
        let parsed = parse_onshape_part_studio_url(
            "https://cad.onshape.com/documents/0f3ca7ede7ca9aebc175ccaf/v/abc000000000000000000000/e/de5d16d475ff6db2d0a55436",
        );
        assert!(
            matches!(&parsed, Ok((d, seg, _, e)) if d.as_str() == DOC && seg.as_str() == "v" && e.as_str() == ELEM),
            "version link: {parsed:?}"
        );
        // Anything that is not a Part Studio link is refused.
        for url in [
            "https://cad.onshape.com/documents/0f3ca7ede7ca9aebc175ccaf",
            "http://cad.onshape.com/documents/0f3ca7ede7ca9aebc175ccaf/w/857a2d7bfb309c433ed57d15/e/de5d16d475ff6db2d0a55436",
            "https://cad.onshape.com/documents/0f3ca7ede7ca9aebc175ccaf/w/857a2d7bfb309c433ed57d15",
            "https://cad.onshape.com/documents/0f3ca7ede7ca9aebc175ccaf/w/857a2d7bfb309c433ed57d15/e/de5d16d475ff6db2d0a554",
            "https://other.example/documents/0f3ca7ede7ca9aebc175ccaf/w/857a2d7bfb309c433ed57d15/e/de5d16d475ff6db2d0a55436",
            "not a url",
        ] {
            assert!(parse_onshape_part_studio_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn agent_job_kinds_and_pools_are_checked() {
        for ok in ["cam.build", "design.analyze", "a1.b-2_c.d"] {
            assert!(check_agent_kind(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "CAM.build",
            "cam",
            ".cam",
            "-cam.build",
            "cam build.x",
            "cam.Build",
        ] {
            assert!(check_agent_kind(bad).is_err(), "{bad}");
        }
        assert!(check_agent_kind(&format!("a.{}", "b".repeat(62))).is_ok());
        assert!(check_agent_kind(&format!("a.{}", "b".repeat(63))).is_err());
        assert!(check_agent_pool("cam-e2e-1.a").is_ok());
        assert!(check_agent_pool("").is_err());
        assert!(check_agent_pool("Cam").is_err());
        assert!(check_agent_pool("cam pool").is_err());
        assert!(check_agent_pool(&"p".repeat(65)).is_err());
        let err = check_agent_kind("CAM")
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("kind"), "the message names the field: {err}");
    }

    #[test]
    fn agent_job_kind_lists_and_json_are_checked() {
        let one = vec!["cam.build".to_string()];
        assert!(check_agent_kinds(&one).is_ok());
        assert!(check_agent_kinds(&[]).is_err());
        assert!(check_agent_kinds(&vec!["cam.build".to_string(); 21]).is_err());
        assert!(check_agent_kinds(&["CAM".to_string()]).is_err());
        assert!(check_agent_json_object("payload", &serde_json::json!({"a": 1})).is_ok());
        assert!(check_agent_json_object("payload", &serde_json::json!([1])).is_err());
        assert!(check_agent_json_object("payload", &serde_json::json!("x")).is_err());
        let big = serde_json::json!({ "s": "x".repeat(AGENT_JOB_JSON_MAX_BYTES) });
        let err = check_agent_json_object("result", &big)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("result"), "the message names the field: {err}");
    }

    #[test]
    fn agent_job_leases_and_progress_are_checked() {
        assert_eq!(check_agent_lease(None).ok(), Some(300));
        assert_eq!(check_agent_lease(Some(10)).ok(), Some(10));
        assert_eq!(check_agent_lease(Some(3600)).ok(), Some(3600));
        assert!(check_agent_lease(Some(9)).is_err());
        assert!(check_agent_lease(Some(3601)).is_err());
        assert_eq!(check_agent_progress(None).ok(), Some(None));
        assert_eq!(check_agent_progress(Some(100)).ok(), Some(Some(100)));
        assert!(check_agent_progress(Some(101)).is_err());
        assert!(check_agent_progress(Some(-1)).is_err());
    }

    /// Company sign-in is listed only when it is configured. Both lists are sorted, have no
    /// duplicates and always name `events_stream`.
    #[test]
    fn capability_features_lists_version_references() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"version_references"));
        }
    }

    #[test]
    fn capability_features_lists_release_bom() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"release_bom"));
        }
    }

    #[test]
    fn capability_features_lists_release_required_properties() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"release_required_properties"));
        }
    }

    #[test]
    fn capability_features_lists_release_bom_check() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"release_bom_check"));
        }
    }

    #[test]
    fn capability_features_lists_bom_types() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"bom_types"));
        }
    }

    #[test]
    fn capability_features_lists_release_bom_flat() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"release_bom_flat"));
        }
    }

    #[test]
    fn capability_features_lists_release_bom_compare() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"release_bom_compare"));
        }
    }

    #[test]
    fn capability_features_lists_references_reported() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"references_reported"));
        }
    }

    #[test]
    fn capability_features_lists_release_drawing_pdf() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"release_drawing_pdf"));
        }
    }

    #[test]
    fn capability_features_lists_release_messages() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"release_messages"));
        }
    }

    #[test]
    fn capability_features_lists_unresolved_references() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"unresolved_references"));
        }
    }

    #[test]
    fn capability_features_lists_item_impact_and_item_relink() {
        for company in [false, true] {
            let features = capability_features(company);
            assert!(features.contains(&"item_impact"), "{features:?}");
            assert!(features.contains(&"item_relink"), "{features:?}");
        }
    }

    #[test]
    fn capability_features_lists_agent_jobs() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"agent_jobs"));
        }
    }

    #[test]
    fn capability_features_lists_preliminary_release() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"preliminary_release"));
        }
    }

    #[test]
    fn release_kind_defaults_to_production_and_refuses_other_text() {
        use pdm_core::revision::ReleaseKind;
        for text in [None, Some(""), Some("  "), Some("production")] {
            assert_eq!(release_kind(text).ok(), Some(ReleaseKind::Production));
        }
        for text in [Some("preliminary"), Some(" preliminary ")] {
            assert_eq!(release_kind(text).ok(), Some(ReleaseKind::Preliminary));
        }
        for text in [Some("Preliminary"), Some("draft")] {
            let err = release_kind(text).err();
            assert_eq!(err.as_ref().map(|e| e.0.status_code()), Some(400));
        }
    }

    #[test]
    fn capability_features_lists_property_delete() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"property_delete"));
        }
    }

    #[test]
    fn capability_features_lists_where_used_releases() {
        for company in [false, true] {
            assert!(capability_features(company).contains(&"where_used_releases"));
        }
    }

    #[test]
    fn capability_features_lists_history_tools() {
        for company in [false, true] {
            let features = capability_features(company);
            assert!(features.contains(&"restore_as_of_date"));
            assert!(features.contains(&"version_compare"));
            assert!(features.contains(&"version_retention"));
        }
    }

    #[test]
    fn capability_features_lists_sign_in_only_when_configured() {
        let without = capability_features(false);
        let with = capability_features(true);
        assert!(!without.contains(&"company_sign_in"));
        assert!(with.contains(&"company_sign_in"));
        assert!(without.contains(&"lease_holders"));
        for list in [&without, &with] {
            assert!(list.contains(&"events_stream"));
            let mut sorted = list.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(&sorted, list, "sorted and unique");
        }
    }

    /// A client written against the original /version schema still decodes a
    /// response with the additive `latest` / `update_available` fields, and a
    /// new client decoding an old response (fields absent) gets serde defaults.
    #[test]
    fn version_json_is_additive() -> serde_json::Result<()> {
        #[derive(Deserialize)]
        struct OldClient {
            name: String,
            version: String,
            build: Option<String>,
            commit: Option<String>,
            built_at: Option<String>,
        }
        #[derive(Deserialize)]
        struct NewClient {
            #[allow(dead_code)]
            name: String,
            #[serde(default)]
            latest: Option<String>,
            #[serde(default)]
            update_available: bool,
        }
        let mut body = version_info();
        body["latest"] = serde_json::json!("V.01-35");
        body["update_available"] = serde_json::json!(true);
        let old: OldClient = serde_json::from_value(body.clone())?;
        assert_eq!(old.name, "solidcraft-pdm");
        assert!(!old.version.is_empty());
        assert_eq!(old.build, body["build"].as_str().map(str::to_owned));
        assert_eq!(old.commit, body["commit"].as_str().map(str::to_owned));
        assert_eq!(old.built_at, body["built_at"].as_str().map(str::to_owned));
        let new: NewClient = serde_json::from_value(body)?;
        assert_eq!(new.latest.as_deref(), Some("V.01-35"));
        assert!(new.update_available);
        // Old wire shape: the new fields must have defaults.
        let legacy: NewClient = serde_json::from_value(version_info())?;
        assert_eq!(legacy.latest, None);
        assert!(!legacy.update_available);
        Ok(())
    }
}
