//! Personal settings and tokens routes.

use super::common::*;
use super::health::is_host_admin;
use super::users::ChangePasswordReq;
use super::users::sso_account_refusal;
use super::users::with_web_sessions_ended;

/// GET /me
pub async fn me(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = authed.user.clone();
    // "staff" or "outside". Null for a token with no user.
    let kind = user
        .as_ref()
        .map(|_| if authed.outside { "outside" } else { "staff" });
    let host_admin = user.as_ref().is_some_and(is_host_admin);
    // How the account signs in: "password" or "sso"; null for a token with no user.
    let sign_in = match user.as_ref() {
        Some(u) => Some(
            pdm_db::get_user_sign_in(&state.pool, u.id)
                .await?
                .unwrap_or_else(|| "password".into()),
        ),
        None => None,
    };
    Ok(serde_json::json!({
        "org_id": authed.org_id,
        "user": user,
        "kind": kind,
        "sign_in": sign_in,
        "host_admin": host_admin,
        "scopes": authed.scopes,
        "password_min_length": state.auth.password.rules.min_chars,
        "hard_delete_role": state.hard_delete_role
    })
    .into())
}

#[derive(Deserialize)]
pub struct PutClientSettingsReq {
    pub payload: serde_json::Value,
}

/// GET /me/settings — this account's client settings (`payload` null: never stored).
pub async fn client_settings_get(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_user(&authed)?.clone();
    let payload = pdm_db::get_client_settings(&state.pool, user.id).await?;
    Ok(serde_json::json!({ "payload": payload }).into())
}

/// PUT /me/settings — store this account's client settings (last write wins).
pub async fn client_settings_put(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<PutClientSettingsReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_user(&authed)?.clone();
    pdm_db::put_client_settings(&state.pool, user.id, &body.payload).await?;
    Ok(serde_json::json!({ "ok": true }).into())
}

/// POST /me/password — change the caller's own password; verifies the current
/// one first. Unlike the admin reset (`/users/{id}/password`), this requires
/// the user to know their existing password.
pub async fn change_own_password(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<ChangePasswordReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_user(&authed)?.clone();
    let org = require_org(&authed);
    // An account on the company sign-in has no password to change.
    if pdm_db::get_user_sign_in(&state.pool, user.id)
        .await?
        .as_deref()
        == Some("sso")
    {
        return Err(sso_account_refusal());
    }
    // Wrong guesses at the current password use the account's slot, as a sign-in does (see `security`).
    let key = pdm_db::sign_in_key(&user.email, Some(org));
    crate::security::take_slot(&state, &key).await?;
    let stored = match &user.password_hash {
        Some(h) if !h.is_empty() => h,
        _ => return Err(AppError(PdmError::BadCredentials)),
    };
    // A current password over the limit is wrong, and is not hashed (as in a sign-in).
    if body
        .current
        .chars()
        .nth(pdm_db::MAX_PASSWORD_CHARS)
        .is_some()
    {
        return Err(AppError(PdmError::BadCredentials));
    }
    if !pdm_db::verify_password(&body.current, stored)? {
        return Err(AppError(PdmError::BadCredentials));
    }
    // The current password is right, so the count starts again now. A refused new password
    // below then leaves no count behind.
    pdm_db::clear_sign_in_failures_for_user(&state.pool, org, &user.email).await?;
    if body.new.chars().nth(pdm_db::MAX_PASSWORD_CHARS).is_some() {
        return Err(AppError(PdmError::BadRequest(
            "a password has at most 1024 characters".into(),
        )));
    }
    if let Some(problem) =
        pdm_core::password_problem(&body.new, &state.auth.password.rules, &user.email)
    {
        return Err(AppError(PdmError::Validation(problem)));
    }
    let hash = pdm_db::hash_password(&body.new)?;
    if !pdm_db::set_user_password(&state.pool, user.id, &hash).await? {
        return Err(sso_account_refusal());
    }
    // A new password voids the links sent before it.
    pdm_db::void_password_links(&state.pool, user.id).await?;
    // The caller's own session stays. The account's other web sign-ins end, when the setting is on.
    let web_sessions_ended = if state.auth.password.ends_sessions {
        Some(pdm_db::delete_web_sessions(&state.pool, user.id, Some(authed.token_id)).await?)
    } else {
        None
    };
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "user.password_changed",
        "user",
        Some(user.id),
        web_sessions_ended.map(|n| serde_json::json!({ "web_sessions_ended": n })),
    )
    .await?;
    Ok(with_web_sessions_ended(serde_json::json!({ "ok": true }), web_sessions_ended).into())
}

/// GET /me/tokens. The caller's own tokens: names, dates and the token this request used. Never
/// the token values.
pub async fn my_tokens(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = require_user(&authed)?;
    let tokens = pdm_db::list_own_tokens(&state.pool, user.id).await?;
    Ok(Json(
        serde_json::json!({ "tokens": tokens, "current": authed.token_id }),
    ))
}

/// DELETE /me/tokens/{token_id}. Revokes one of the caller's own tokens, for example after a lost
/// PC.
pub async fn revoke_my_token(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(token_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    if !pdm_db::delete_own_token(&state.pool, user.id, token_id).await? {
        return Err(AppError(PdmError::NotFound(format!("token {token_id}"))));
    }
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "auth.token_revoked",
        "token",
        Some(token_id),
        None,
    )
    .await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}
