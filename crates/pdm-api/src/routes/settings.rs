//! System settings routes.

use super::common::*;
use super::health::caller_is_host_admin;
use super::health::host_path;
use super::health::require_host_admin;
use super::health::version_info;

#[derive(Deserialize)]
pub struct PreviewStyleReq {
    pub preview_style: String,
}

pub async fn get_preview_style(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    Ok(Json(
        serde_json::json!({"preview_style":pdm_db::get_preview_style(&state.pool, authed.org_id).await?}),
    ))
}

pub async fn put_preview_style(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<PreviewStyleReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "admin")?;
    Ok(Json(
        serde_json::json!({"preview_style":pdm_db::set_preview_style(&state.pool, authed.org_id, &body.preview_style).await?}),
    ))
}

/// The release kind that a request names. No kind, or an empty one, is a production release, so
/// clients that send no kind keep today's behavior. 400 for any other text.
pub(crate) fn release_kind(
    text: Option<&str>,
) -> Result<pdm_core::revision::ReleaseKind, AppError> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(pdm_core::revision::ReleaseKind::Production);
    };
    pdm_core::revision::ReleaseKind::parse(text).ok_or_else(|| {
        AppError(PdmError::BadRequest(
            "kind must be 'production' or 'preliminary'".into(),
        ))
    })
}

#[derive(Deserialize)]
pub struct GpuPolicyReq {
    pub gpu_policy: String,
}

/// GET /settings/gpu-policy — how preview snapshots are rendered.
pub async fn get_gpu_policy(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let gpu_policy = pdm_db::get_gpu_policy(&state.pool, org).await?;
    Ok(serde_json::json!({ "gpu_policy": gpu_policy }).into())
}

#[derive(Deserialize)]
pub struct MailSettingsReq {
    pub mode: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub from: Option<String>,
    pub tls: Option<String>,
    pub login_url: Option<String>,
    pub jmap_session_url: Option<String>,
    pub jmap_token: Option<String>,
    pub jmap_auth: Option<String>,
    pub oauth_issuer: Option<String>,
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub oauth_scopes: Option<String>,
}

/// GET /settings/mail — org SMTP settings (password never returned).
pub async fn get_mail_settings(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    Ok(crate::mail_oauth_routes::settings_view(&state, org)
        .await?
        .into())
}

/// PUT /settings/mail — save org mail settings (admin). An empty password or JMAP token keeps the
/// current one. The token is write-only: the answer reports only whether it is set.
pub async fn put_mail_settings(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<MailSettingsReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let current =
        crate::mail::MailSettings::from_json(&pdm_db::get_mail_settings(&state.pool, org).await?);
    let was_signed_in = current.uses_oauth();
    let mode = body
        .mode
        .map(|m| m.trim().to_string())
        .unwrap_or(current.mode);
    if !crate::mail::MODES.contains(&mode.as_str()) {
        return Err(AppError(PdmError::BadRequest(
            "mode must be smtp, gmail_api, gmail_signed_in or jmap".into(),
        )));
    }
    let jmap_auth = body
        .jmap_auth
        .map(|a| a.trim().to_string())
        .unwrap_or(current.jmap_auth);
    if !matches!(jmap_auth.as_str(), "token" | "oidc") {
        return Err(AppError(PdmError::BadRequest(
            "jmap_auth must be token or oidc".into(),
        )));
    }
    let jmap_session_url = body
        .jmap_session_url
        .map(|u| u.trim().to_string())
        .unwrap_or(current.jmap_session_url);
    if mode == "jmap" || !jmap_session_url.is_empty() {
        crate::mail::check_https_url(
            &jmap_session_url,
            "the JMAP session address",
            crate::mail::MailEnv::from_env().allow_http,
        )
        .map_err(AppError)?;
    }
    let tls = body.tls.unwrap_or(current.tls);
    if !matches!(tls.as_str(), "starttls" | "tls" | "none") {
        return Err(AppError(PdmError::BadRequest(
            "tls must be starttls, tls or none".into(),
        )));
    }
    // A new secret needs a ready key (409 otherwise). A blank one keeps the stored value.
    let (password, password_sealed) = crate::mail::secret_for_save(
        &state.settings_key,
        crate::secrets::Purpose::MailPassword,
        org,
        body.password.as_deref(),
        &current.password,
        &current.password_sealed,
        state.settings_key_required,
    )?;
    let (jmap_token, jmap_token_sealed) = crate::mail::secret_for_save(
        &state.settings_key,
        crate::secrets::Purpose::MailJmapToken,
        org,
        body.jmap_token.as_deref(),
        &current.jmap_token,
        &current.jmap_token_sealed,
        state.settings_key_required,
    )?;
    let oauth_client_secret_sealed = crate::mail::oauth_client_secret_for_save(
        &state.settings_key,
        org,
        body.oauth_client_secret.as_deref(),
        &current.oauth_client_secret_sealed,
    )?;
    let saved = crate::mail::MailSettings {
        mode,
        host: body.host.unwrap_or(current.host),
        port: body.port.unwrap_or(current.port),
        username: body.username.unwrap_or(current.username),
        password,
        password_sealed,
        from: body.from.unwrap_or(current.from),
        tls,
        login_url: body.login_url.unwrap_or(current.login_url),
        jmap_session_url,
        jmap_token,
        jmap_token_sealed,
        jmap_auth,
        oauth_issuer: body
            .oauth_issuer
            .map(|i| i.trim().to_string())
            .unwrap_or(current.oauth_issuer),
        oauth_client_id: body
            .oauth_client_id
            .map(|c| c.trim().to_string())
            .unwrap_or(current.oauth_client_id),
        oauth_client_secret_sealed,
        oauth_scopes: body
            .oauth_scopes
            .map(|s| s.trim().to_string())
            .unwrap_or(current.oauth_scopes),
        oauth_access_token: String::new(),
    };
    pdm_db::set_mail_settings(&state.pool, org, &saved.to_stored_json()).await?;
    // A mode that no longer signs in drops its mailbox connection in the same request, so the
    // answer shows the mailbox as not connected.
    if was_signed_in && !saved.uses_oauth() {
        pdm_db::delete_mail_oauth_connection(&state.pool, org).await?;
    }
    Ok(crate::mail_oauth_routes::settings_view(&state, org)
        .await?
        .into())
}

/// POST /settings/mail/test — send a test message to the signed-in admin.
pub async fn test_mail_settings(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_admin(&authed)?;
    let org = require_org(&authed);
    let settings =
        crate::mail::MailSettings::from_json(&pdm_db::get_mail_settings(&state.pool, org).await?);
    let mail = crate::mail_oauth_routes::sendable(&state, org, &settings).await?;
    crate::mail::send_mail(
        &mail,
        &admin.email,
        "Foundry PDM mail test",
        "This is a test message from Foundry PDM. Mail is working.\n",
    )
    .await?;
    Ok(serde_json::json!({ "ok": true, "to": admin.email }).into())
}

#[derive(Deserialize)]
pub struct OnshapeSettingsReq {
    pub base_url: Option<String>,
    pub access_key: Option<String>,
    pub secret: Option<String>,
    pub default_project_id: Option<Uuid>,
    pub folder_sync_enabled: Option<bool>,
    pub folder_sync_router: Option<bool>,
}

/// GET /settings/onshape — org Onshape API keys (secret never returned).
pub async fn get_onshape_settings(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let raw = pdm_db::get_onshape_settings(&state.pool, org).await?;
    Ok(crate::onshape::OnshapeSettings::from_json(&raw)
        .public()
        .into())
}

/// PUT /settings/onshape — save Onshape API keys (admin). Empty secret keeps the current one.
pub async fn put_onshape_settings(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<OnshapeSettingsReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    if let Some(project_id) = body.default_project_id
        && pdm_db::get_project(&state.pool, project_id, org)
            .await?
            .is_none()
    {
        return Err(AppError(PdmError::NotFound(format!(
            "project {project_id}"
        ))));
    }
    let current = crate::onshape::OnshapeSettings::from_json(
        &pdm_db::get_onshape_settings(&state.pool, org).await?,
    );
    let secret = match body.secret.as_deref().map(str::trim) {
        Some("") | None => current.secret,
        Some(s) => s.to_string(),
    };
    let saved = crate::onshape::OnshapeSettings {
        base_url: body
            .base_url
            .unwrap_or(current.base_url)
            .trim()
            .trim_end_matches('/')
            .to_string(),
        access_key: body.access_key.unwrap_or(current.access_key),
        secret,
        default_project_id: body.default_project_id.or(current.default_project_id),
        folder_sync_enabled: body
            .folder_sync_enabled
            .unwrap_or(current.folder_sync_enabled),
        folder_sync_router: body
            .folder_sync_router
            .unwrap_or(current.folder_sync_router),
    };
    pdm_db::set_onshape_settings(
        &state.pool,
        org,
        &serde_json::json!({
            "base_url": saved.base_url,
            "access_key": saved.access_key,
            "secret": saved.secret,
            "default_project_id": saved.default_project_id,
            "folder_sync_enabled": saved.folder_sync_enabled,
            "folder_sync_router": saved.folder_sync_router,
        }),
    )
    .await?;
    Ok(saved.public().into())
}

/// The saved host-admin auto-update switch for a product (a missing row reads
/// as enabled; a DB hiccup reads as enabled so the status endpoints stay up).
async fn auto_update_setting(state: &AppState, target: pdm_db::AutoUpdateTarget) -> bool {
    pdm_db::host_auto_update_enabled(&state.pool, target)
        .await
        .unwrap_or(true)
}

/// GET /settings/cad-cli — installed SolidCraft CLI vs the newest release of
/// its settings repo, plus the tool's install settings.
pub async fn get_cad_cli(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let path = std::env::var("PDM_SOLVECRAFT_CLI")
        .unwrap_or_else(|_| pdm_update::CAD_CLI_DEFAULT_PATH.to_string());
    let installed = tokio::process::Command::new(&path)
        .arg("--version")
        .output()
        .await
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string());
    let setting = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::CadCli).await?;
    let repo = tool_repo_in_effect(pdm_db::ToolKey::CadCli, &setting);
    let version = tool_version_in_effect(pdm_db::ToolKey::CadCli, &setting);
    let host = caller_is_host_admin(&authed);
    // The release lookup goes to GitHub; only host admins, who can act on it, trigger it.
    let latest = if host {
        pdm_update::fetch_release(&repo, "latest")
            .await
            .ok()
            .map(|r| r.tag_name)
    } else {
        None
    };
    let update_available = match (&latest, &installed) {
        (Some(tag), Some(cur)) => pdm_update::is_newer(tag, cur),
        (Some(_), None) => true,
        _ => false,
    };
    let env_off = pdm_update::cad_cli_update_disabled();
    let auto_update_setting = auto_update_setting(&state, pdm_db::AutoUpdateTarget::CadCli).await;
    let provenance = pdm_update::read_tool_info(std::path::Path::new(&path));
    let versions = tool_versions_json(host, "cad-cli", &repo, &version).await;
    let mut out = tool_setting_json(pdm_db::ToolKey::CadCli, &setting);
    let extra = serde_json::json!({
        "path": host_path(&authed, path),
        "installed": installed,
        "latest": latest,
        "update_available": update_available,
        "versions": versions,
        "provenance": provenance,
        "needs_install": needs_install(
            installed.is_some(),
            provenance.as_ref().map(|i| (i.repo.as_str(), i.channel.as_str())),
            &repo,
            &version,
        ),
        "auto_update": !env_off && auto_update_setting,
        "auto_update_env_off": env_off,
        "auto_update_setting": auto_update_setting,
        "source": pdm_update::github_releases_url(&repo),
    });
    if let Some(extra) = extra.as_object() {
        out.extend(extra.clone());
    }
    Ok(serde_json::Value::Object(out).into())
}

/// POST /settings/cad-cli/update — download the CLI release the settings name
/// onto this host now (host admin).
pub async fn update_cad_cli(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let setting = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::CadCli).await?;
    refuse_tool_off(pdm_db::ToolKey::CadCli, &setting)?;
    let repo = tool_repo_in_effect(pdm_db::ToolKey::CadCli, &setting);
    let version = tool_version_in_effect(pdm_db::ToolKey::CadCli, &setting);
    let dest = std::env::var("PDM_SOLVECRAFT_CLI")
        .unwrap_or_else(|_| pdm_update::CAD_CLI_DEFAULT_PATH.to_string());
    let tag = pdm_update::apply_cad_cli_for(std::path::Path::new(&dest), &repo, &version)
        .await
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    Ok(serde_json::json!({ "ok": true, "installed": tag, "path": dest }).into())
}

/// GET /settings/dutchman — the installed Dutchman (native-CAD → SolidCraft
/// feature-tree converter), this org's conversion settings, the tool's install
/// settings, and the release versions to pick from.
pub async fn get_dutchman(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let path = pdm_update::dutchman_cli_path();
    let installed = if std::path::Path::new(&path).exists() {
        pdm_update::dutchman_version_of(std::path::Path::new(&path)).await
    } else {
        None
    };
    let info = pdm_update::read_dutchman_info(std::path::Path::new(&path));
    let settings = pdm_db::get_dutchman_settings(&state.pool, org).await?;
    let setting = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::Dutchman).await?;
    let repo = tool_repo_in_effect(pdm_db::ToolKey::Dutchman, &setting);
    let version = tool_version_in_effect(pdm_db::ToolKey::Dutchman, &setting);
    // Release and version lookups go to GitHub; only host admins, who pick the
    // version, trigger them. Everyone else gets the current version as the only option.
    let host = caller_is_host_admin(&authed);
    let latest = if host {
        pdm_update::fetch_release(&repo, "latest")
            .await
            .ok()
            .map(|r| r.tag_name)
    } else {
        None
    };
    // A due update: no binary yet, or the installed build came from another
    // repo or version than the settings (the boot/interval loop chases marker changes).
    let update_available = !std::path::Path::new(&path).exists()
        || info
            .as_ref()
            .map(|i| i.channel != version || !i.repo.is_empty() && i.repo != repo)
            .unwrap_or(true);
    let channels = tool_versions_json(host, "dutchman", &repo, &version).await;
    let env_off = pdm_update::dutchman_update_disabled();
    let auto_update_setting = auto_update_setting(&state, pdm_db::AutoUpdateTarget::Dutchman).await;
    let needs_install = needs_install(
        std::path::Path::new(&path).exists(),
        info.as_ref().map(|i| (i.repo.as_str(), i.channel.as_str())),
        &repo,
        &version,
    );
    let mut out = tool_setting_json(pdm_db::ToolKey::Dutchman, &setting);
    let extra = serde_json::json!({
        // Where Dutchman lives on the host: host admins only, as for the CAD CLI.
        "path": host_path(&authed, path),
        "installed": installed,
        "info": info,
        "settings": settings,
        "latest": latest,
        "update_available": update_available,
        // The version menu (the "channels" name stays for old clients).
        "versions": channels.clone(),
        "channels": channels,
        "provenance": info,
        "needs_install": needs_install,
        "auto_update": !env_off && auto_update_setting,
        "auto_update_env_off": env_off,
        "auto_update_setting": auto_update_setting,
        "source": pdm_update::github_releases_url(&repo),
    });
    if let Some(extra) = extra.as_object() {
        out.extend(extra.clone());
    }
    Ok(serde_json::Value::Object(out).into())
}

/// PUT /settings/dutchman — this org's Dutchman conversion settings (admin); the release
/// channel is server-wide and needs a host admin.
#[derive(serde::Deserialize)]
pub struct DutchmanSettingsReq {
    channel: Option<String>,
    preset: Option<String>,
    part_positions: Option<String>,
    verify: Option<bool>,
    timeout_secs: Option<u64>,
    onshape_max_calls: Option<u32>,
}

pub async fn save_dutchman(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<DutchmanSettingsReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let mut settings = pdm_db::get_dutchman_settings(&state.pool, org).await?;
    // The release channel is server-wide (one Dutchman binary serves every organization):
    // only a host admin changes it. Re-sending the current channel with the org's own
    // conversion options stays open to org admins.
    let new_channel = body
        .channel
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && *s != settings.channel);
    if let Some(v) = &new_channel {
        require_host_admin(&authed)?;
        settings.channel = v.clone();
    }
    if let Some(v) = body.preset.filter(|s| !s.trim().is_empty()) {
        settings.preset = v.trim().to_string();
    }
    if let Some(v) = body.part_positions.filter(|s| !s.trim().is_empty()) {
        settings.part_positions = v.trim().to_string();
    }
    if let Some(v) = body.verify {
        settings.verify = v;
    }
    if let Some(v) = body.timeout_secs {
        settings.timeout_secs = v;
    }
    if let Some(v) = body.onshape_max_calls {
        settings.onshape_max_calls = v;
    }
    settings.validate()?;
    if let Some(v) = &new_channel {
        pdm_db::set_host_dutchman_channel(&state.pool, v).await?;
    }
    pdm_db::set_dutchman_settings(&state.pool, org, &settings).await?;
    Ok(serde_json::json!({ "settings": settings }).into())
}

/// GET /settings/nest-defaults — the org's saved laser-nest create-panel
/// defaults (null when unset).
pub async fn get_nest_defaults(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let defaults = pdm_db::get_org_nest_defaults(&state.pool, org).await?;
    Ok(serde_json::json!({ "defaults": defaults }).into())
}

/// PUT /settings/nest-defaults — save the org's laser-nest defaults (admin).
///
/// Mounting holes: omitted keeps the saved values; an explicit `null` clears
/// them; a table must be complete and valid to be saved. The request is read
/// as raw JSON for this one distinction: `null` deserializes to `None` for
/// the double-`Option`, the same as an omitted field, so the typed body
/// cannot tell a clear from an omission.
pub async fn save_nest_defaults(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(raw): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    if matches!(raw.get("mountHoles"), Some(v) if !v.is_null()) {
        // A table (or any other non-null value) must be a complete, valid
        // mounting-hole settings table.
        match serde_json::from_value::<pdm_nesting::mount::MountHoleSettings>(
            raw["mountHoles"].clone(),
        ) {
            Ok(s) if s.validate().is_empty() => {}
            Ok(s) => {
                return Err(AppError(PdmError::Validation(format!(
                    "mountHoles: {}",
                    s.validate().join("; ")
                ))));
            }
            Err(e) => {
                return Err(AppError(PdmError::Validation(format!(
                    "mountHoles must be a complete mounting-hole settings table: {e}"
                ))));
            }
        }
    }
    let clear_mount_holes = raw.get("mountHoles").is_some_and(|v| v.is_null());
    let omit_mount_holes = raw.get("mountHoles").is_none();
    let mut body: pdm_core::NestDefaults =
        serde_json::from_value(raw).map_err(|e| AppError(PdmError::Validation(e.to_string())))?;
    if clear_mount_holes {
        // Explicit clear.
        body.mount_holes = None;
    } else if omit_mount_holes {
        // Omitted: keep the saved values.
        body.mount_holes = pdm_db::get_org_nest_defaults(&state.pool, org)
            .await?
            .and_then(|d| d.mount_holes);
    }
    pdm_db::set_org_nest_defaults(&state.pool, org, &body).await?;
    Ok(serde_json::json!({ "defaults": body }).into())
}

/// POST /settings/dutchman/update — pull the release the server's settings
/// reference onto this host now (host admin).
pub async fn update_dutchman(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let setting = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::Dutchman).await?;
    refuse_tool_off(pdm_db::ToolKey::Dutchman, &setting)?;
    let repo = tool_repo_in_effect(pdm_db::ToolKey::Dutchman, &setting);
    let channel = tool_version_in_effect(pdm_db::ToolKey::Dutchman, &setting);
    let dest = std::path::PathBuf::from(pdm_update::dutchman_cli_path());
    let rel = pdm_update::apply_dutchman_tag_for(&dest, &repo, &channel, &channel)
        .await
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    Ok(serde_json::json!({
        "ok": true,
        "channel": channel,
        "installed": rel.tag_name,
        "path": dest.to_string_lossy(),
    })
    .into())
}

/// Where the SolidCraft web build is served from at runtime: the portal
/// directory's `editors/solidcraft` (the image layout), else the source tree's
/// `static/editors/solidcraft` (dev).
pub(crate) fn solidcraft_web_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = pdm_update::solidcraft_web_dir() {
        return Some(dir);
    }
    let dev = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("static/editors/solidcraft");
    dev.is_dir().then_some(dev)
}

/// GET /settings/solidcraft-web — the installed "Edit in SolidCraft web" build
/// vs the newest release of its settings repo, plus the tool's install settings.
pub async fn get_solidcraft_web(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let dir = solidcraft_web_dir();
    let installed = dir
        .as_ref()
        .and_then(|d| pdm_update::installed_solidcraft_web_version(d));
    let setting = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::SolidcraftWeb).await?;
    let repo = tool_repo_in_effect(pdm_db::ToolKey::SolidcraftWeb, &setting);
    // The release lookup goes to GitHub; only host admins, who can act on it, trigger it.
    let latest = if caller_is_host_admin(&authed) {
        pdm_update::fetch_release(&repo, "latest")
            .await
            .ok()
            .map(|r| r.tag_name)
    } else {
        None
    };
    let update_available = match (&latest, &installed) {
        (Some(tag), Some(cur)) => pdm_update::is_newer(tag, cur),
        _ => false,
    };
    let env_off = pdm_update::sc_web_update_disabled();
    let auto_update_setting =
        auto_update_setting(&state, pdm_db::AutoUpdateTarget::SolidcraftWeb).await;
    let host = caller_is_host_admin(&authed);
    let version = tool_version_in_effect(pdm_db::ToolKey::SolidcraftWeb, &setting);
    let provenance = dir.as_ref().and_then(|d| pdm_update::read_scweb_info(d));
    let versions = tool_versions_json(host, "solidcraft-web", &repo, &version).await;
    let mut out = tool_setting_json(pdm_db::ToolKey::SolidcraftWeb, &setting);
    let extra = serde_json::json!({
        "dir": dir.and_then(|d| host_path(&authed, d.to_string_lossy().into_owned())),
        "installed": installed,
        "latest": latest,
        "update_available": update_available,
        "versions": versions,
        "provenance": provenance,
        "needs_install": needs_install(
            installed.is_some(),
            provenance.as_ref().map(|i| (i.repo.as_str(), i.channel.as_str())),
            &repo,
            &version,
        ),
        "auto_update": !env_off && auto_update_setting,
        "auto_update_env_off": env_off,
        "auto_update_setting": auto_update_setting,
        "source": pdm_update::github_releases_url(&repo),
    });
    if let Some(extra) = extra.as_object() {
        out.extend(extra.clone());
    }
    Ok(serde_json::Value::Object(out).into())
}

/// The ArtCraft editor dirs this deployment serves (the portal's
/// `editors/<app>` when it ships them, otherwise the source-tree copies for a
/// dev checkout, so the panel can still show what is installed).
pub(crate) fn artcraft_editor_dirs() -> Vec<(String, std::path::PathBuf)> {
    pdm_update::craft_editor_dirs().unwrap_or_else(|| {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("static")
            .join("editors");
        pdm_update::CRAFT_APPS
            .iter()
            .map(|(app, _)| (app.to_string(), root.join(app)))
            .collect()
    })
}

/// GET /settings/artcraft — the bundled ArtCraft editors (PdfCraft / CadCraft)
/// vs the newest releases of their settings repos, each editor's install
/// settings, plus the shared auto-update switch.
pub async fn get_artcraft(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let host = caller_is_host_admin(&authed);
    let mut editors = Vec::new();
    for (app, name) in pdm_update::CRAFT_APPS {
        let dir = artcraft_editor_dirs()
            .iter()
            .find(|(a, _)| a == app)
            .map(|(_, d)| d.clone())
            .unwrap_or_else(|| std::path::PathBuf::from(app));
        let installed = pdm_update::installed_craft_version(&dir);
        let tool = pdm_db::ToolKey::parse(app)
            .ok_or_else(|| AppError(PdmError::Internal("unknown craft editor".into())))?;
        let setting = pdm_db::host_tool_setting(&state.pool, tool).await?;
        let repo = tool_repo_in_effect(tool, &setting);
        let version = tool_version_in_effect(tool, &setting);
        let latest = if host {
            pdm_update::fetch_release(&repo, "latest")
                .await
                .ok()
                .map(|r| r.tag_name)
        } else {
            None
        };
        let update_available = match (&latest, &installed) {
            (Some(l), Some(i)) => pdm_update::is_newer(l, i),
            (Some(_), None) => true,
            _ => false,
        };
        // The record of what the installed build came from; an image-baked
        // build has none (and needs install until the first check replaces it).
        let provenance = pdm_update::read_craft_info(&dir).map(|i| {
            serde_json::json!({
                "repo": i.repo, "channel": i.channel, "tag": i.tag, "version": i.version,
            })
        });
        let versions = tool_versions_json(host, tool.api_name(), &repo, &version).await;
        let mut editor = tool_setting_json(tool, &setting);
        let extra = serde_json::json!({
            "app": app,
            "name": name,
            "dir": host_path(&authed, dir.to_string_lossy().into_owned()),
            "installed": installed,
            "latest": latest,
            "update_available": update_available,
            "versions": versions,
            "provenance": provenance,
            "needs_install": needs_install(
                installed.is_some(),
                provenance.as_ref().and_then(|p| {
                    Some((
                        p.get("repo")?.as_str()?,
                        p.get("channel")?.as_str()?,
                    ))
                }),
                &repo,
                &version,
            ),
            "source": pdm_update::github_releases_url(&repo),
        });
        if let Some(extra) = extra.as_object() {
            editor.extend(extra.clone());
        }
        editors.push(serde_json::Value::Object(editor));
    }
    let env_off = pdm_update::craft_update_disabled();
    let auto_update_setting = auto_update_setting(&state, pdm_db::AutoUpdateTarget::Craft).await;
    Ok(serde_json::json!({
        "editors": editors,
        "auto_update": !env_off && auto_update_setting,
        "auto_update_env_off": env_off,
        "auto_update_setting": auto_update_setting,
        "source": "https://github.com/storytold",
    })
    .into())
}

/// POST /settings/artcraft/update — pull the release each editor's settings
/// name now (host admin).
pub async fn update_artcraft(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let dirs = pdm_update::craft_editor_dirs().ok_or_else(|| {
        AppError(PdmError::BadRequest(
            "no ArtCraft editor directory on this server (PDM_PORTAL_DIR)".into(),
        ))
    })?;
    let mut installed = Vec::new();
    let mut failed = Vec::new();
    let mut skipped = Vec::new();
    for (app, dir) in dirs {
        let tool = match pdm_db::ToolKey::parse(&app) {
            Some(tool) => tool,
            None => {
                failed.push(serde_json::json!({ "app": app, "error": "unknown editor" }));
                continue;
            }
        };
        let setting = pdm_db::host_tool_setting(&state.pool, tool).await?;
        // A tool the settings turn off, or the deployment opts out of, is not
        // downloaded — the same refusal the "Install now" button gets.
        if let Err(e) = refuse_tool_off(tool, &setting) {
            skipped.push(serde_json::json!({ "app": app, "error": e.0.to_string() }));
            continue;
        }
        let repo = tool_repo_in_effect(tool, &setting);
        let version = tool_version_in_effect(tool, &setting);
        match pdm_update::apply_craft_editor_for(&app, &dir, &repo, &version).await {
            Ok(tag) => installed.push(serde_json::json!({ "app": app, "installed": tag })),
            Err(e) => failed.push(serde_json::json!({ "app": app, "error": e.to_string() })),
        }
    }
    if installed.is_empty() {
        let why = if skipped.is_empty() {
            "no ArtCraft editor updated".to_string()
        } else {
            format!(
                "no ArtCraft editor updated: {}",
                skipped
                    .iter()
                    .map(|s| {
                        format!(
                            "{}: {}",
                            s["app"].as_str().unwrap_or("?"),
                            s["error"].as_str().unwrap_or("?")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        };
        return Err(AppError(PdmError::Internal(why)));
    }
    Ok(serde_json::json!({
        "ok": true,
        "installed": installed,
        "failed": failed,
        "skipped": skipped,
    })
    .into())
}

/// PUT /settings/pdm-release-repo — change the server-wide PDM release repository.
#[derive(serde::Deserialize)]
pub struct PdmReleaseRepoReq {
    repo: String,
}

pub async fn save_pdm_release_repo(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<PdmReleaseRepoReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let repo = if body.repo.trim().is_empty() {
        None
    } else {
        Some(
            pdm_update::parse_repo_input(&body.repo, &pdm_update::base_url()).ok_or_else(|| {
                AppError(PdmError::BadRequest(
                    "Enter owner/repo or a repository URL on the configured Gitea server.".into(),
                ))
            })?,
        )
    };
    {
        let mut update = state.update.write().await;
        pdm_db::set_host_pdm_update_repo(&state.pool, repo).await?;
        let previous = update.effective_repo();
        update.repo_override = repo.map(str::to_owned);
        if update.effective_repo() != previous {
            update.latest = None;
            update.update_available = false;
        }
    }
    if !pdm_update::check_disabled() {
        let build = version_info();
        let current = build["build"]
            .as_str()
            .or_else(|| build["version"].as_str())
            .unwrap_or_default();
        pdm_update::boot_check(state.update, None, current).await;
    }
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// PUT /settings/auto-update — the host-admin auto-update switch for one
/// product ("cad-cli" | "solidcraft-web" | "dutchman" | "artcraft"). The
/// System panel replaced this switch with the per-tool Install switch and
/// version menu (PUT /settings/tools/{tool}); the switch stays for old
/// clients: off turns the tool's Install switch off (it keeps working with the
/// build it has, the server just never downloads or updates it), on turns it
/// back on. The repo and the version are never touched here: turning the
/// switch back on resumes the version the tool tracks (a Dutchman `nightly`
/// stays `nightly`).
#[derive(serde::Deserialize)]
pub struct AutoUpdateReq {
    target: String,
    enabled: bool,
}

pub async fn save_auto_update(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<AutoUpdateReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let target = match body.target.as_str() {
        "cad-cli" => pdm_db::AutoUpdateTarget::CadCli,
        "solidcraft-web" => pdm_db::AutoUpdateTarget::SolidcraftWeb,
        "dutchman" => pdm_db::AutoUpdateTarget::Dutchman,
        "artcraft" => pdm_db::AutoUpdateTarget::Craft,
        _ => {
            return Err(AppError(PdmError::BadRequest(
                "unknown auto-update target".into(),
            )));
        }
    };
    // The new model's records, kept in step with the legacy switch: the switch
    // is the Install switch of every tool the target covers. The repo and the
    // version stay as they are.
    let tools: &[pdm_db::ToolKey] = match target {
        pdm_db::AutoUpdateTarget::CadCli => &[pdm_db::ToolKey::CadCli],
        pdm_db::AutoUpdateTarget::SolidcraftWeb => &[pdm_db::ToolKey::SolidcraftWeb],
        pdm_db::AutoUpdateTarget::Dutchman => &[pdm_db::ToolKey::Dutchman],
        pdm_db::AutoUpdateTarget::Craft => &[pdm_db::ToolKey::Pdfcraft, pdm_db::ToolKey::Cadcraft],
    };
    for tool in tools {
        let tool = *tool;
        let mut setting = pdm_db::host_tool_setting(&state.pool, tool).await?;
        if setting.enabled != body.enabled {
            setting.enabled = body.enabled;
            pdm_db::set_host_tool_setting(&state.pool, tool, &setting).await?;
        }
    }
    pdm_db::set_host_auto_update(&state.pool, target, body.enabled).await?;
    Ok(serde_json::json!({
        "ok": true,
        "target": body.target,
        "enabled": body.enabled,
        "pinned": [],
    })
    .into())
}

/// The env vars that lock a tool's repo / version fields for this deployment:
/// a set variable wins over the saved setting, and the panel shows the field
/// as locked with the variable's name. An unset variable locks nothing.
/// Only Dutchman has them today.
fn env_locks(tool: pdm_db::ToolKey) -> (Option<&'static str>, Option<&'static str>) {
    let set = |name: &'static str| -> Option<&'static str> {
        std::env::var(name)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|_| name)
    };
    match tool {
        pdm_db::ToolKey::Dutchman => (
            set(pdm_update::DUTCHMAN_REPO_ENV),
            set(pdm_update::DUTCHMAN_CHANNEL_ENV),
        ),
        _ => (None, None),
    }
}

/// The repo in effect for a tool: the deployment env var when set (it wins),
/// else the saved setting (the record defaults it to the upstream repo).
fn tool_repo_in_effect(tool: pdm_db::ToolKey, setting: &pdm_db::ToolSetting) -> String {
    let env = match tool {
        pdm_db::ToolKey::Dutchman => std::env::var(pdm_update::DUTCHMAN_REPO_ENV).ok(),
        _ => None,
    };
    pdm_update::repo_in_effect(env.as_deref(), &setting.repo, tool.default_repo())
}

/// The version spec in effect for a tool: the deployment env var when set (it
/// wins), else the saved setting.
fn tool_version_in_effect(tool: pdm_db::ToolKey, setting: &pdm_db::ToolSetting) -> String {
    let env = match tool {
        pdm_db::ToolKey::Dutchman => std::env::var(pdm_update::DUTCHMAN_CHANNEL_ENV).ok(),
        _ => None,
    };
    pdm_update::version_in_effect(env.as_deref(), &setting.version)
}

/// The env var that is the deployment-level opt-out of a tool's updates:
/// `0` there keeps the System panel's Install switch off for this deployment.
fn update_env_name(tool: pdm_db::ToolKey) -> &'static str {
    match tool {
        pdm_db::ToolKey::CadCli => pdm_update::CAD_CLI_UPDATE_ENV,
        pdm_db::ToolKey::SolidcraftWeb => pdm_update::SC_WEB_UPDATE_ENV,
        pdm_db::ToolKey::Dutchman => pdm_update::DUTCHMAN_UPDATE_ENV,
        pdm_db::ToolKey::Pdfcraft | pdm_db::ToolKey::Cadcraft => pdm_update::CRAFT_UPDATE_ENV,
    }
}

/// The settings block every `/settings/{tool}` answer carries: the server-wide
/// record, the repo and version in effect, and which fields the env locks.
fn tool_setting_json(
    tool: pdm_db::ToolKey,
    setting: &pdm_db::ToolSetting,
) -> serde_json::Map<String, serde_json::Value> {
    let (repo_env, version_env) = env_locks(tool);
    let mut map = serde_json::Map::new();
    map.insert("tool".into(), serde_json::json!(tool.api_name()));
    map.insert("enabled".into(), serde_json::json!(setting.enabled));
    map.insert(
        "repo".into(),
        serde_json::json!(tool_repo_in_effect(tool, setting)),
    );
    map.insert(
        "version".into(),
        serde_json::json!(tool_version_in_effect(tool, setting)),
    );
    map.insert(
        "default_repo".into(),
        serde_json::json!(tool.default_repo()),
    );
    map.insert(
        "update_env".into(),
        serde_json::json!(update_env_name(tool)),
    );
    map.insert(
        "locked_by_env".into(),
        serde_json::json!({ "repo": repo_env, "version": version_env }),
    );
    map
}

/// The version menu with the current version included: a pin the repo's
/// recent-tags list does not show (an older tag, or one written without the
/// repo's leading `v`) stays visible and selected instead of the menu
/// silently reading `latest`.
fn ensure_current_version(
    mut options: Vec<(String, String)>,
    version: &str,
) -> Vec<(String, String)> {
    if !options.iter().any(|(value, _)| value == version) {
        options.insert(0, (version.to_string(), format!("{version} (current)")));
    }
    options
}

/// The version menu of a tool's repo for the answer: the host admin's pick
/// list (`latest`, `nightly`, recent tags), or the current version alone for
/// everyone else (the list goes to GitHub; only the picker needs it).
async fn tool_versions_json(
    host: bool,
    tool: &str,
    repo: &str,
    version: &str,
) -> serde_json::Value {
    if !host {
        return serde_json::json!([{ "value": version, "label": version }]);
    }
    pdm_update::tool_versions(tool, repo).await.map_or_else(
        |_| {
            serde_json::json!([
                { "value": "latest", "label": "Latest stable" },
                { "value": version, "label": version },
            ])
        },
        |opts| {
            serde_json::json!(
                ensure_current_version(opts, version)
                    .into_iter()
                    .map(|(value, label)| serde_json::json!({ "value": value, "label": label }))
                    .collect::<Vec<_>>()
            )
        },
    )
}

/// Whether the installed build matches the settings (the System panel's
/// "Needs install" badge): a build is there, and its record names the same
/// repo and version spec. No record (an image-baked build) needs install
/// until the first check adopts it.
fn needs_install(
    installed_present: bool,
    provenance: Option<(&str, &str)>,
    repo: &str,
    version: &str,
) -> bool {
    !installed_present
        || !matches!(provenance, Some((p_repo, p_channel)) if p_repo == repo && p_channel == version)
}

/// Where a tool installs on this host, or `None` where there is nothing to
/// install in place (a source-tree dev run has no portal directory).
fn tool_install_dir(tool: pdm_db::ToolKey) -> Option<std::path::PathBuf> {
    match tool {
        pdm_db::ToolKey::CadCli => Some(std::path::PathBuf::from(
            std::env::var("PDM_SOLVECRAFT_CLI")
                .unwrap_or_else(|_| pdm_update::CAD_CLI_DEFAULT_PATH.to_string()),
        )),
        pdm_db::ToolKey::Dutchman => {
            Some(std::path::PathBuf::from(pdm_update::dutchman_cli_path()))
        }
        pdm_db::ToolKey::SolidcraftWeb => solidcraft_web_dir(),
        pdm_db::ToolKey::Pdfcraft | pdm_db::ToolKey::Cadcraft => artcraft_editor_dirs()
            .into_iter()
            .find(|(app, _)| app == tool.api_name())
            .map(|(_, dir)| dir),
    }
}

/// Install or update one tool now, the way the boot/interval loops do.
async fn ensure_tool_now(
    tool: pdm_db::ToolKey,
    dest: &std::path::Path,
    repo: &str,
    version: &str,
) -> Result<Option<String>, pdm_update::Error> {
    match tool {
        pdm_db::ToolKey::CadCli => pdm_update::ensure_cad_cli_for(dest, repo, version).await,
        pdm_db::ToolKey::Dutchman => {
            pdm_update::ensure_dutchman_for_repo(dest, repo, version).await
        }
        pdm_db::ToolKey::SolidcraftWeb => {
            pdm_update::ensure_solidcraft_web_for(dest, repo, version).await
        }
        pdm_db::ToolKey::Pdfcraft => {
            pdm_update::ensure_craft_for("pdfcraft", dest, repo, version).await
        }
        pdm_db::ToolKey::Cadcraft => {
            pdm_update::ensure_craft_for("cadcraft", dest, repo, version).await
        }
    }
}

/// The install a settings change starts right away (the PUT handler spawns it
/// so the change takes effect without waiting for the hourly loop).
async fn run_tool_install(
    tool: pdm_db::ToolKey,
    dest: std::path::PathBuf,
    repo: String,
    version: String,
) {
    match ensure_tool_now(tool, &dest, &repo, &version).await {
        Ok(Some(tag)) => {
            tracing::info!(
                tool = tool.api_name(),
                tag,
                "installed the tool after a settings change"
            )
        }
        Ok(None) => tracing::debug!(
            tool = tool.api_name(),
            "tool is current after a settings change"
        ),
        Err(e) => {
            tracing::warn!(
                tool = tool.api_name(),
                "install after a settings change failed: {e}"
            )
        }
    }
}

/// Whether a tool's updates are opted out at the deployment level (the env
/// vars `PDM_CLI_UPDATE`, `PDM_WEB_UPDATE`, `PDM_DUTCHMAN_UPDATE` and
/// `PDM_CRAFT_UPDATE`): where one is `0`, a settings change does not start an
/// install and "Install now" is refused with the variable's name.
fn update_env_gate(tool: pdm_db::ToolKey) -> Result<(), &'static str> {
    let disabled = match tool {
        pdm_db::ToolKey::CadCli => pdm_update::cad_cli_update_disabled(),
        pdm_db::ToolKey::SolidcraftWeb => pdm_update::sc_web_update_disabled(),
        pdm_db::ToolKey::Dutchman => pdm_update::dutchman_update_disabled(),
        pdm_db::ToolKey::Pdfcraft | pdm_db::ToolKey::Cadcraft => {
            pdm_update::craft_update_disabled()
        }
    };
    if disabled {
        Err(update_env_name(tool))
    } else {
        Ok(())
    }
}

/// Refuse a download of a tool the settings turn off or the deployment's env
/// var opts out of, with the same answer the "Install now" button gets: every
/// endpoint that pulls a release checks this first, so a tool that is off is
/// never downloaded — not by the loops, not by a settings change, and not by
/// the old update-now endpoints.
fn refuse_tool_off(tool: pdm_db::ToolKey, setting: &pdm_db::ToolSetting) -> Result<(), AppError> {
    if !setting.enabled {
        return Err(AppError(PdmError::BadRequest(format!(
            "{} is turned off in Settings › System — turn Install on first",
            tool.api_name()
        ))));
    }
    if let Err(env) = update_env_gate(tool) {
        return Err(AppError(PdmError::BadRequest(format!(
            "{env}=0 keeps this deployment from downloading {}",
            tool.api_name()
        ))));
    }
    Ok(())
}

/// GET /settings/tools/{tool}/versions — the version menu for a tool's repo:
/// `latest`, `nightly` where the repo publishes one, and the recent release
/// tags, each checked to carry the asset the tool needs for this platform and
/// architecture (a fork without a Linux tarball is refused with a clear
/// message).
pub async fn tool_versions_menu(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(tool): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let tool = pdm_db::ToolKey::parse(&tool)
        .ok_or_else(|| AppError(PdmError::BadRequest("unknown tool".into())))?;
    let setting = pdm_db::host_tool_setting(&state.pool, tool).await?;
    let repo = tool_repo_in_effect(tool, &setting);
    let version = tool_version_in_effect(tool, &setting);
    let versions = pdm_update::tool_versions(tool.api_name(), &repo)
        .await
        .map(|opts| ensure_current_version(opts, &version))
        .map_err(|e| AppError(PdmError::BadRequest(e.to_string())))?;
    Ok(serde_json::json!({
        "tool": tool.api_name(),
        "repo": repo,
        "versions": versions
            .into_iter()
            .map(|(value, label)| serde_json::json!({ "value": value, "label": label }))
            .collect::<Vec<_>>(),
    })
    .into())
}

/// PUT /settings/tools/{tool} — a tool's install settings (host admin): the
/// Install switch, the release repo (`owner/repo`, checked to exist with
/// releases before saving) and the version to track. A repo or version an env
/// var locks cannot change. Changing the repo or the version starts the
/// tool's install right away. Writes an audit row.
#[derive(serde::Deserialize)]
pub struct ToolSettingReq {
    enabled: Option<bool>,
    repo: Option<String>,
    version: Option<String>,
}

pub async fn save_tool_setting(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(tool): Path<String>,
    Json(body): Json<ToolSettingReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_host_admin(&authed)?;
    let tool = pdm_db::ToolKey::parse(&tool)
        .ok_or_else(|| AppError(PdmError::BadRequest("unknown tool".into())))?;
    let mut setting = pdm_db::host_tool_setting(&state.pool, tool).await?;
    let (repo_env, version_env) = env_locks(tool);
    if let Some(repo) = body.repo.map(|s| s.trim().to_string()) {
        if repo != setting.repo {
            if let Some(env) = repo_env {
                return Err(AppError(PdmError::BadRequest(format!(
                    "{env} locks the repository for this deployment"
                ))));
            }
            if !pdm_db::valid_tool_repo(&repo) {
                return Err(AppError(PdmError::BadRequest(
                    "repository must be an owner/repo (GitHub), not a URL".into(),
                )));
            }
            pdm_update::check_tool_repo(&repo)
                .await
                .map_err(|e| AppError(PdmError::BadRequest(e.to_string())))?;
            setting.repo = repo;
        }
    }
    if let Some(version) = body.version.map(|s| s.trim().to_string()) {
        if version != setting.version {
            if let Some(env) = version_env {
                return Err(AppError(PdmError::BadRequest(format!(
                    "{env} locks the version for this deployment"
                ))));
            }
            if !pdm_db::valid_tool_version(&version) {
                return Err(AppError(PdmError::BadRequest(
                    "version must be a release tag, latest or nightly".into(),
                )));
            }
            setting.version = version;
        }
    }
    if let Some(enabled) = body.enabled {
        setting.enabled = enabled;
    }
    pdm_db::set_host_tool_setting(&state.pool, tool, &setting).await?;
    pdm_db::record_audit(
        &state.pool,
        authed.org_id,
        Some(user.id),
        "",
        "host.tool_setting_updated",
        "server",
        None,
        Some(serde_json::json!({
            "tool": tool.api_name(),
            "enabled": setting.enabled,
            "repo": setting.repo,
            "version": setting.version,
        })),
    )
    .await?;
    // A settings change installs right away, not at the next hourly loop —
    // unless the deployment's env var opts this tool's updates out.
    let mut install_started = false;
    if setting.enabled
        && update_env_gate(tool).is_ok()
        && let Some(dest) = tool_install_dir(tool)
    {
        let repo = tool_repo_in_effect(tool, &setting);
        let version = tool_version_in_effect(tool, &setting);
        tokio::spawn(run_tool_install(tool, dest, repo, version));
        install_started = true;
    }
    Ok(serde_json::json!({
        "tool": tool.api_name(),
        "setting": setting,
        "install_started": install_started,
    })
    .into())
}

/// POST /settings/tools/{tool}/install — install or update this tool now
/// (host admin), the way the hourly loop would. A tool the settings turn off
/// is refused.
pub async fn install_tool_now(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(tool): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let tool = pdm_db::ToolKey::parse(&tool)
        .ok_or_else(|| AppError(PdmError::BadRequest("unknown tool".into())))?;
    let setting = pdm_db::host_tool_setting(&state.pool, tool).await?;
    refuse_tool_off(tool, &setting)?;
    let dest = tool_install_dir(tool).ok_or_else(|| {
        AppError(PdmError::BadRequest(
            "no install directory for this tool on this server (PDM_PORTAL_DIR)".into(),
        ))
    })?;
    let repo = tool_repo_in_effect(tool, &setting);
    let version = tool_version_in_effect(tool, &setting);
    match ensure_tool_now(tool, &dest, &repo, &version).await {
        Ok(Some(tag)) => Ok(serde_json::json!({
            "ok": true, "tool": tool.api_name(), "installed": tag,
            "path": dest.to_string_lossy(),
        })
        .into()),
        Ok(None) => Ok(serde_json::json!({
            "ok": true, "tool": tool.api_name(), "installed": null,
            "path": dest.to_string_lossy(), "current": true,
        })
        .into()),
        Err(e) => Err(AppError(PdmError::Internal(e.to_string()))),
    }
}

/// DELETE /settings/tools/{tool}/files — remove the tool's installed files
/// from this host (host admin; the System panel's "Remove installed files",
/// behind a confirm dialog). The tool's Install switch turns off with the
/// removal, so the hourly loop does not reinstall it: turning Install back on
/// installs the chosen version. Writes an audit row.
pub async fn remove_tool_files(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(tool): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_host_admin(&authed)?;
    let tool = pdm_db::ToolKey::parse(&tool)
        .ok_or_else(|| AppError(PdmError::BadRequest("unknown tool".into())))?;
    let dest = tool_install_dir(tool).ok_or_else(|| {
        AppError(PdmError::BadRequest(
            "no install directory for this tool on this server (PDM_PORTAL_DIR)".into(),
        ))
    })?;
    let mut removed = Vec::new();
    let result = match tool {
        pdm_db::ToolKey::CadCli | pdm_db::ToolKey::Dutchman => {
            // The binary, its info file, and (for the CLI) its alias.
            let mut targets = vec![dest.clone(), pdm_update::tool_info_path(&dest)];
            if tool == pdm_db::ToolKey::CadCli {
                targets.push(dest.parent().unwrap_or(&dest).join("solvecraft-cli"));
            }
            for path in targets {
                if path.exists() {
                    match std::fs::remove_file(&path) {
                        Ok(()) => removed.push(path.to_string_lossy().into_owned()),
                        Err(e) => {
                            return Err(AppError(PdmError::Internal(format!(
                                "remove {}: {e}",
                                path.to_string_lossy()
                            ))));
                        }
                    }
                }
            }
            Ok(())
        }
        pdm_db::ToolKey::SolidcraftWeb | pdm_db::ToolKey::Pdfcraft | pdm_db::ToolKey::Cadcraft => {
            if dest.is_dir() {
                match std::fs::remove_dir_all(&dest) {
                    Ok(()) => {
                        removed.push(dest.to_string_lossy().into_owned());
                        Ok(())
                    }
                    Err(e) => Err(AppError(PdmError::Internal(format!(
                        "remove {}: {e}",
                        dest.to_string_lossy()
                    )))),
                }
            } else {
                Ok(())
            }
        }
    };
    result?;
    // The removal turns the tool off: with the files gone the hourly loop
    // would otherwise reinstall it at the next check, and the confirm dialog
    // promises the tool stays off until it is installed again.
    let mut setting = pdm_db::host_tool_setting(&state.pool, tool).await?;
    setting.enabled = false;
    pdm_db::set_host_tool_setting(&state.pool, tool, &setting).await?;
    pdm_db::record_audit(
        &state.pool,
        authed.org_id,
        Some(user.id),
        "",
        "host.tool_files_removed",
        "server",
        None,
        Some(serde_json::json!({
            "tool": tool.api_name(),
            "removed": removed,
            "enabled": false,
        })),
    )
    .await?;
    Ok(serde_json::json!({
        "ok": true,
        "tool": tool.api_name(),
        "removed": removed,
        "enabled": false,
    })
    .into())
}

/// POST /settings/solidcraft-web/update — download the web build the settings
/// name onto this host now (host admin).
pub async fn update_solidcraft_web(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let dir = solidcraft_web_dir().ok_or_else(|| {
        AppError(PdmError::BadRequest(
            "no SolidCraft web build directory on this server (PDM_PORTAL_DIR)".into(),
        ))
    })?;
    let setting = pdm_db::host_tool_setting(&state.pool, pdm_db::ToolKey::SolidcraftWeb).await?;
    refuse_tool_off(pdm_db::ToolKey::SolidcraftWeb, &setting)?;
    let repo = tool_repo_in_effect(pdm_db::ToolKey::SolidcraftWeb, &setting);
    let version = tool_version_in_effect(pdm_db::ToolKey::SolidcraftWeb, &setting);
    let tag = pdm_update::apply_solidcraft_web_for(&dir, &repo, &version)
        .await
        .map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    Ok(serde_json::json!({ "ok": true, "installed": tag, "dir": dir.to_string_lossy() }).into())
}

/// PUT /settings/gpu-policy — set the server-wide preview renderer policy (host admin; the
/// renderer runs on the shared worker). `auto` | `hardware` | `software` | `cpu`.
pub async fn put_gpu_policy(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<GpuPolicyReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let gpu_policy = pdm_db::set_gpu_policy(&state.pool, &body.gpu_policy).await?;
    Ok(serde_json::json!({ "gpu_policy": gpu_policy }).into())
}

#[derive(Deserialize)]
pub struct WorkerLimitsReq {
    pub max_tasks: i32,
    pub cpu_cores: i32,
}

fn worker_limits_json(limits: pdm_db::WorkerLimits) -> serde_json::Value {
    let cpu_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    serde_json::json!({
        "max_tasks": limits.max_tasks,
        "cpu_cores": limits.cpu_cores,
        "cpu_count": cpu_count,
        "saved": limits.max_tasks.is_some(),
    })
}

/// GET /settings/worker-limits — how many background tasks may run at once, and
/// how many CPU cores each one may use. Unset fields are null until a host
/// admin saves them (the worker then keeps `PDM_WORKER_CONCURRENCY`).
pub async fn get_worker_limits(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_org(&authed);
    let limits = pdm_db::get_worker_limits(&state.pool).await?;
    Ok(worker_limits_json(limits).into())
}

/// PUT /settings/worker-limits — host admin. The worker reads this on its next
/// poll. `cpu_cores` of 0 means every core. Tasks past `max_tasks` stay queued.
pub async fn put_worker_limits(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<WorkerLimitsReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let limits = pdm_db::set_worker_limits(&state.pool, body.max_tasks, body.cpu_cores).await?;
    Ok(worker_limits_json(limits).into())
}

/// Body of `PUT /settings/retention`.
#[derive(Deserialize)]
pub struct RetentionSettingsReq {
    /// `all`, `last_n` or `released_plus_last_n`.
    pub mode: String,
    /// How many versions of every item a mode that keeps a count keeps (1 to 1000).
    pub keep: Option<i32>,
}

/// The retention settings of `org`, with the vault's storage used. The answer of both
/// `GET /settings/retention` and `PUT /settings/retention`.
async fn retention_settings_answer(
    state: &AppState,
    org: Uuid,
) -> Result<serde_json::Value, AppError> {
    let policy = pdm_db::get_retention_policy(&state.pool, org).await?;
    let usage = pdm_db::storage_usage(&state.pool, org).await?;
    Ok(serde_json::json!({
        "mode": policy.mode.as_str(),
        "keep": policy.keep,
        "usage": usage,
    }))
}

/// GET /settings/retention — the organization's version retention policy and the storage its
/// vault holds. An admin's setting, checked here (the role middleware lets every role read).
pub async fn get_retention_settings(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    Ok(retention_settings_answer(&state, org).await?.into())
}

/// PUT /settings/retention — saves the organization's version retention policy (admin).
/// `all` keeps every version; `last_n` keeps the last `keep` of every item;
/// `released_plus_last_n` keeps the released versions plus the last `keep`. Pruning never removes
/// a released version or one still referenced, whatever the mode.
pub async fn put_retention_settings(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<RetentionSettingsReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let Some(mode) = pdm_db::RetentionMode::parse(body.mode.trim()) else {
        return Err(AppError(PdmError::BadRequest(
            "mode must be all, last_n or released_plus_last_n".into(),
        )));
    };
    let keep = body.keep.unwrap_or(pdm_db::RETENTION_KEEP_DEFAULT);
    if mode.needs_keep()
        && !(pdm_db::RETENTION_KEEP_MIN..=pdm_db::RETENTION_KEEP_MAX).contains(&keep)
    {
        return Err(AppError(PdmError::BadRequest(format!(
            "keep must be from {} to {}",
            pdm_db::RETENTION_KEEP_MIN,
            pdm_db::RETENTION_KEEP_MAX
        ))));
    }
    pdm_db::set_retention_policy(&state.pool, org, &pdm_db::RetentionPolicy { mode, keep }).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "settings.retention",
        "settings",
        None,
        Some(serde_json::json!({ "mode": mode.as_str(), "keep": keep })),
    )
    .await?;
    Ok(retention_settings_answer(&state, org).await?.into())
}

/// Body of `POST /settings/retention/prune`.
#[derive(Deserialize)]
pub struct PruneRetentionReq {
    /// Works out the plan without deleting anything. Default: false.
    pub dry_run: Option<bool>,
}

/// POST /settings/retention/prune — removes the versions the retention policy does not keep,
/// then deletes the blobs nothing references anymore (admin). A dry run answers the plan without
/// deleting. Never removed: a released version, the head of an item, a version a surviving
/// version uses, one a manufacturing record pins or one an open checkout points at. The answer
/// names every version and blob removed, and the bytes freed.
pub async fn run_retention_prune(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<PruneRetentionReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let dry_run = body.dry_run.unwrap_or(false);
    let outcome = pdm_db::prune_retention(&state.pool, org, dry_run).await?;
    // The blob rows are gone with the transaction; the storage objects go after it. A failed
    // delete leaves an orphan object: it is counted and logged, never guessed at again.
    let mut storage_errors = 0;
    if !dry_run {
        for blob in &outcome.blobs {
            // The object store is keyed by SHA-256 across every organization.
            // This org's row is already gone; leave the bytes when another
            // row still names them.
            let still_stored = pdm_db::blob_sha_still_stored(&state.pool, &blob.sha256)
                .await
                .unwrap_or(true);
            if still_stored {
                continue;
            }
            if let Err(e) = state.store.delete(&blob.sha256).await {
                tracing::warn!(blob = %blob.sha256, error = %e, "prune: storage object not deleted");
                storage_errors += 1;
            }
        }
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(user.id),
            "",
            "settings.retention_pruned",
            "settings",
            None,
            Some(serde_json::json!({
                "mode": outcome.mode.as_str(),
                "keep": outcome.keep,
                "versions_removed": outcome.versions.len(),
                "blobs_removed": outcome.blobs.len(),
                "bytes_freed": outcome.bytes_freed,
                "storage_errors": storage_errors,
            })),
        )
        .await?;
    }
    Ok(serde_json::json!({
        "dry_run": dry_run,
        "mode": outcome.mode.as_str(),
        "keep": outcome.keep,
        "versions": outcome.versions,
        "blobs": outcome.blobs,
        "bytes_freed": outcome.bytes_freed,
        "storage_errors": storage_errors,
    })
    .into())
}
