//! Health, version and system info routes.

use super::common::*;
use super::settings::artcraft_editor_dirs;
use super::settings::solidcraft_web_dir;

/// The last line of `out` that is not empty once trimmed (and trimmed).
fn last_nonempty_line(out: &str) -> Option<&str> {
    out.lines().map(str::trim).rfind(|l| !l.is_empty())
}

/// GET /healthz
pub async fn healthz() -> &'static str {
    "ok"
}

/// GET /readyz — checks DB connectivity.
pub async fn readyz(State(state): State<AppState>) -> Result<Json<serde_json::Value>, AppError> {
    let db_ok = sqlx::query("SELECT 1").execute(&state.pool).await.is_ok();
    Ok(serde_json::json!({ "ready": db_ok, "db": db_ok }).into())
}

/// What build is running: name, package version, the test-build tag
/// (`PDM_BUILD_TAG`, e.g. "V.01-01" — null when unset), git commit ("unknown"
/// outside a checkout) and the build date. Served by `GET /version` and logged
/// at startup.
pub fn version_info() -> serde_json::Value {
    serde_json::json!({
        "name": "solidcraft-pdm",
        "version": env!("CARGO_PKG_VERSION"),
        "build": std::env::var("PDM_BUILD_TAG").ok().filter(|s| !s.is_empty()),
        "commit": option_env!("PDM_API_COMMIT"),
        "built_at": option_env!("PDM_API_BUILD_DATE")
    })
}

/// GET /version — what build of the PDM server is running (public, no auth).
/// `latest` (null until the boot-time release check has run) and
/// `update_available` are additive: old clients that deserialize the
/// original five fields keep working.
pub async fn version(State(state): State<AppState>) -> Json<serde_json::Value> {
    let mut info = version_info();
    let update = state.update.read().await;
    info["latest"] = serde_json::json!(update.latest);
    info["update_available"] = serde_json::json!(update.update_available);
    Json(info)
}

/// The API version that `GET /capabilities` reports. Raise it only for a change that breaks
/// existing clients. A new feature does not raise it. It adds a name to `features` instead.
pub const API_VERSION: u32 = 1;

/// The optional features this server has now, sorted and without duplicates. `company_sign_in`
/// is listed only when company sign-in (OIDC) is configured.
pub fn capability_features(company_sign_in: bool) -> Vec<&'static str> {
    let mut features = vec![
        "agent_jobs",
        "bom_types",
        "device_sign_in",
        "events_stream",
        "item_impact",
        "item_paths",
        "item_relink",
        "laser_nests",
        "lease_holders",
        "nc_programs",
        "part_documents",
        "preliminary_release",
        "preview_model",
        "property_delete",
        "references_reported",
        "release_bom",
        "release_bom_check",
        "release_bom_compare",
        "release_bom_flat",
        "release_drawing_pdf",
        "release_messages",
        "release_required_properties",
        "restore_as_of_date",
        "unresolved_references",
        "version_compare",
        "version_references",
        "version_retention",
        "where_used_releases",
    ];
    if company_sign_in {
        features.push("company_sign_in");
    }
    features.sort_unstable();
    features
}

/// GET /capabilities: the API version and the optional features of this server (public, no
/// auth). A client reads `features` to find out which features are there now, and keeps its old
/// behavior for a feature that is missing. `tools` lists each bundled tool's state (the Install
/// switch and whether its files are on this host), so the desktop agent and integrations can
/// hide what the server does not offer.
pub async fn capabilities(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "api": API_VERSION,
        "version": env!("CARGO_PKG_VERSION"),
        "features": capability_features(state.oidc.is_some()),
        "tools": tool_states(&state).await,
    }))
}

/// Each bundled tool's state: whether it is turned on in Settings › System
/// (a host admin's Install switch; an unreadable setting reads as on) and
/// whether its files are on this host.
async fn tool_states(state: &AppState) -> serde_json::Value {
    let mut tools = serde_json::Map::new();
    for tool in pdm_db::ToolKey::ALL {
        let enabled = pdm_db::host_tool_setting(&state.pool, tool)
            .await
            .map(|s| s.enabled)
            .unwrap_or(true);
        let installed = match tool {
            pdm_db::ToolKey::CadCli => std::path::Path::new(
                &std::env::var("PDM_SOLVECRAFT_CLI")
                    .unwrap_or_else(|_| pdm_update::CAD_CLI_DEFAULT_PATH.to_string()),
            )
            .exists(),
            pdm_db::ToolKey::Dutchman => {
                std::path::Path::new(&pdm_update::dutchman_cli_path()).exists()
            }
            pdm_db::ToolKey::SolidcraftWeb => solidcraft_web_dir().is_some(),
            pdm_db::ToolKey::Pdfcraft | pdm_db::ToolKey::Cadcraft => artcraft_editor_dirs()
                .iter()
                .any(|(app, dir)| app == tool.api_name() && dir.is_dir()),
        };
        tools.insert(
            tool.api_name().into(),
            serde_json::json!({ "enabled": enabled, "installed": installed }),
        );
    }
    serde_json::Value::Object(tools)
}

/// GET /system-info — what the web UI "System" panel shows. Every signed-in user gets the
/// PDM build, whether the SolidCraft CAD CLI is there and its version, the GPU policy and their
/// own organization's counts. Host admins also get what describes the whole server: the
/// infrastructure (PostgreSQL, object storage), uptime, server-wide organization and user
/// counts, the CLI path and errors, and the GPU survey (which runs the CLI on the host).
/// `host_details` says which of the two the caller got.
pub async fn system_info(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let host = caller_is_host_admin(&authed);

    // Bundled SolidCraft CAD CLI — the engine the PDM worker drives for analysis,
    // previews and CAD restatement. Report its path and `--version`.
    let cli_path = std::env::var("PDM_SOLVECRAFT_CLI")
        .unwrap_or_else(|_| "/usr/local/bin/solvecraft-cli".into());
    let mut cli = serde_json::json!({ "path": cli_path, "present": false, "version": null });
    if std::path::Path::new(&cli_path).exists() {
        cli["present"] = serde_json::json!(true);
        match Command::new(&cli_path).arg("--version").output().await {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                // `solvecraft-cli --version` prints a deprecation note then "solidcraft-cli X.Y.Z";
                // take the last non-empty stdout line, falling back to stderr.
                let has_digit = |s: &str| s.bytes().any(|b| b.is_ascii_digit());
                let mut version: Option<String> = last_nonempty_line(&stdout).map(str::to_string);
                if version.as_deref().is_none_or(|v| !has_digit(v)) {
                    version = last_nonempty_line(&stderr).map(str::to_string);
                }
                cli["version"] = serde_json::json!(version);
            }
            Err(e) => cli["error"] = serde_json::json!(format!("failed to run CLI --version: {e}")),
        }
    }

    let projects =
        sqlx::query_scalar::<_, i64>("SELECT count(*)::bigint FROM projects WHERE org_id = $1")
            .bind(org)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
    let items = sqlx::query_scalar::<_, i64>(
        "SELECT count(*)::bigint FROM items
          WHERE org_id = $1 AND archived_at IS NULL AND document_of IS NULL",
    )
    .bind(org)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let files =
        sqlx::query_scalar::<_, i64>("SELECT count(*)::bigint FROM files WHERE org_id = $1")
            .bind(org)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
    let revisions = sqlx::query_scalar::<_, i64>(
        "SELECT count(*)::bigint FROM file_revisions WHERE org_id = $1",
    )
    .bind(org)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    // The release-check result, so the System panel's Update row can link out.
    let pdm = {
        let update = state.update.read().await;
        let mut pdm = version_info();
        pdm["latest"] = serde_json::json!(update.latest);
        pdm["update_available"] = serde_json::json!(update.update_available);
        if host {
            pdm["releases_url"] =
                serde_json::json!(pdm_update::releases_page_url_for(&update.effective_repo()));
            pdm["repo_override"] = serde_json::json!(update.repo_override);
            pdm["default_repo"] = serde_json::json!(pdm_update::repo());
        }
        pdm
    };

    let gpu_policy = pdm_db::get_gpu_policy(&state.pool, org)
        .await
        .unwrap_or_else(|_| "auto".into());

    if !host {
        let version = cli["version"].as_str().and_then(plain_version);
        return Ok(serde_json::json!({
            "host_details": false,
            "pdm": pdm,
            "solidcraft_cli": { "present": cli["present"], "version": version },
            "gpu": { "policy": gpu_policy },
            "counts": {
                "projects": projects, "items": items, "files": files, "revisions": revisions
            }
        })
        .into());
    }

    // PostgreSQL version (e.g. "PostgreSQL 16.3 (Debian …)" → "PostgreSQL 16.3").
    let pg_raw = sqlx::query_scalar::<_, String>("SELECT version()")
        .fetch_one(&state.pool)
        .await
        .ok();
    let pg_version = pg_raw
        .as_deref()
        .map(|v| v.split_whitespace().take(2).collect::<Vec<_>>().join(" "));

    // Object storage backend (MinIO/S3 or local dir) from env.
    let storage_local = std::env::var("PDM_STORAGE_LOCAL").ok();
    let storage_kind = if storage_local.is_some() {
        "local"
    } else {
        "minio/s3"
    };
    let storage_endpoint = std::env::var("PDM_S3_ENDPOINT").ok();
    let storage_bucket = std::env::var("PDM_S3_BUCKET").ok();
    // The latest validation of the admin-provided vault folder (see `host_vault_check`).
    let vault_check = state.vault_check.read().await.clone();

    // Server-wide counts.
    let orgs = sqlx::query_scalar::<_, i64>("SELECT count(*)::bigint FROM organizations")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let users = sqlx::query_scalar::<_, i64>("SELECT count(*)::bigint FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);

    let mut gpu = serde_json::json!({ "policy": gpu_policy, "survey": serde_json::Value::Null });
    if std::path::Path::new(&cli_path).exists() {
        match Command::new(&cli_path)
            .arg("gpu")
            .arg("--policy")
            .arg(&gpu_policy)
            .output()
            .await
        {
            Ok(out) if out.status.success() => {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
                    gpu["survey"] = v;
                } else {
                    gpu["error"] = serde_json::json!(String::from_utf8_lossy(&out.stderr));
                }
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                gpu["error"] = serde_json::json!(
                    last_nonempty_line(&err)
                        .unwrap_or("CLI gpu failed")
                        .to_string()
                );
            }
            Err(e) => gpu["error"] = serde_json::json!(format!("failed to run CLI gpu: {e}")),
        }
    }

    // The worker registry (issue #135): which worker processes claim jobs —
    // including ones on another server or container — what kinds each claims
    // and how many jobs it holds. A worker beats every 20 s, so a beat older
    // than a minute means it is not running (the same minute after which the
    // workers put its jobs back in the queue).
    let workers = match pdm_db::list_workers(&state.pool).await {
        Ok(list) => {
            let running = pdm_db::running_job_counts(&state.pool)
                .await
                .unwrap_or_default();
            let now = chrono::Utc::now();
            list.iter()
                .map(|w| {
                    serde_json::json!({
                        "name": w.name,
                        "kinds": w.kinds,
                        "build": w.build,
                        "host": w.host,
                        "last_seen": w.last_seen.to_rfc3339(),
                        "online": (now - w.last_seen).num_seconds()
                            < pdm_db::STALE_WORKER_AFTER_SECS.into(),
                        "running": running.get(&w.name).copied().unwrap_or(0),
                    })
                })
                .collect::<Vec<_>>()
        }
        Err(e) => {
            tracing::warn!(error = %e, "worker registry not read");
            vec![]
        }
    };

    Ok(serde_json::json!({
        "host_details": true,
        "pdm": pdm,
        "solidcraft_cli": cli,
        "gpu": gpu,
        "postgres": { "version": pg_version, "ok": pg_raw.is_some() },
        "storage": {
            "kind": storage_kind,
            "endpoint": storage_endpoint,
            "bucket": storage_bucket,
            "local_path": storage_local,
            "vault_check": vault_check
        },
        "workers": workers,
        "uptime_seconds": state.started_at.elapsed().as_secs(),
        "counts": {
            "organizations": orgs, "users": users,
            "projects": projects, "items": items, "files": files, "revisions": revisions
        }
    })
    .into())
}

/// How long a vault-folder re-check may run before the request gives up on it. The probes
/// are blocking fs I/O; a hung NFS or SMB mount must not hold the request (or a runtime
/// thread) forever. The abandoned blocking task is not cancelable: it finishes on its own
/// and removes its probe files, and a later re-check simply runs the probes again.
const VAULT_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// POST /host/vault-check — re-run the validation of the admin-provided vault folder.
///
/// The folder is the one the server stores blobs in (`PDM_STORAGE_LOCAL`). The report replaces
/// the one from the start (System › Infrastructure shows it); a report without failures lifts
/// the write block a failed check put on the store, a report with failures puts it back. The
/// probes write and remove their own files, so the check is safe to run at any time.
///
/// Re-checks run one at a time (the second waits for the first), off the async runtime via
/// `spawn_blocking`, and the request gives up after [`VAULT_CHECK_TIMEOUT`]: a folder that
/// does not answer (a hung mount) answers `502` and leaves the stored report and any write
/// block untouched.
pub async fn host_vault_check(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let Some(dir) = std::env::var("PDM_STORAGE_LOCAL").ok() else {
        return Err(AppError(PdmError::BadRequest(
            "no local vault folder is configured (PDM_STORAGE_LOCAL); storage is S3/MinIO".into(),
        )));
    };
    // One check at a time: a second click waits for the first instead of interleaving its
    // probes and reports. The lock covers the timeout too, so a timed-out check does not
    // let a second one start beside it.
    let _serialized = state.vault_check_lock.lock().await;
    let dir_for_check = dir.clone();
    let checked = tokio::time::timeout(
        VAULT_CHECK_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            pdm_storage::vault_check::validate_vault_dir(std::path::Path::new(&dir_for_check))
        }),
    )
    .await;
    let report = match checked {
        Err(_elapsed) => {
            tracing::error!(
                path = %dir,
                timeout_secs = VAULT_CHECK_TIMEOUT.as_secs(),
                "vault folder check timed out; the folder may be on an unresponsive mount"
            );
            return Err(AppError(PdmError::Storage(format!(
                "the vault folder check timed out after {} s — the folder may be on an unresponsive mount; fix the mount and re-check (a write block from an earlier check stays until a check completes)",
                VAULT_CHECK_TIMEOUT.as_secs()
            ))));
        }
        Ok(Err(e)) => {
            return Err(AppError(PdmError::Internal(format!(
                "the vault folder check could not be run: {e}"
            ))));
        }
        Ok(Ok(report)) => report,
    };
    if report.ok {
        state.store.allow_writes();
        tracing::info!(path = %dir, "vault folder re-check passed");
    } else {
        state.store.block_writes(report.summary());
        tracing::error!(
            path = %dir,
            summary = %report.summary(),
            "vault folder re-check failed; blob writes are blocked"
        );
    }
    *state.vault_check.write().await = Some(report.clone());
    let value =
        serde_json::to_value(&report).map_err(|e| AppError(PdmError::Internal(e.to_string())))?;
    Ok(Json(value))
}

/// A host admin: an active admin with `is_host_admin` (see `pdm_db::set_host_admin`).
pub(crate) fn is_host_admin(user: &User) -> bool {
    user.is_host_admin && user.active && user.role == "admin"
}

/// Whether the caller is a host admin (service accounts are not).
pub(crate) fn caller_is_host_admin(authed: &Authed) -> bool {
    authed.user.as_ref().is_some_and(is_host_admin)
}

/// Where a binary or build lives on the host is shown to host admins only.
pub(crate) fn host_path(authed: &Authed, path: String) -> Option<String> {
    caller_is_host_admin(authed).then_some(path)
}

/// A version line as everyone may see it ("solidcraft-cli 0.27.1"); anything else, such as a
/// loader error naming paths on the host, is left out.
fn plain_version(line: &str) -> Option<String> {
    let line = line.trim();
    let ok = (1..=64).contains(&line.len())
        && line.bytes().any(|b| b.is_ascii_digit())
        && line
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._+-()".contains(&b));
    ok.then(|| line.to_string())
}

/// Host-admin only: for what the whole server shares (the CAD CLI and web editor builds on
/// this host, the Dutchman release channel, the preview GPU policy), which org admins of one
/// organization must not change for every other one.
pub(crate) fn require_host_admin(authed: &Authed) -> Result<&User, AppError> {
    let user = require_user(authed)?;
    if !is_host_admin(user) {
        return Err(AppError(PdmError::Forbidden(
            "only a host admin can change this: it applies to the whole server, not just this \
             organization — ask a host admin"
                .into(),
        )));
    }
    Ok(user)
}

/// Only a host admin may act on a host admin's account (password, tokens, profile): an org
/// admin who could reset it could sign in as them and become a host admin.
pub(crate) fn require_may_manage(actor: &User, target: &User) -> Result<(), AppError> {
    if target.is_host_admin && !is_host_admin(actor) {
        return Err(AppError(PdmError::Forbidden(
            "only a host admin can change a host admin's account".into(),
        )));
    }
    Ok(())
}
