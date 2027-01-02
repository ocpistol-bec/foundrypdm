//! Users and sign-in administration routes.

use super::common::*;
use super::health::require_host_admin;
use super::health::require_may_manage;
#[derive(Deserialize)]
pub struct PartNumberPrefixReq {
    pub category: String,
    pub prefix: String,
}

#[derive(Deserialize)]
pub struct SetPasswordReq {
    pub password: String,
}

#[derive(Deserialize)]
pub struct ChangePasswordReq {
    pub current: String,
    pub new: String,
}

/// GET /settings/part-number-prefixes — list the org's configured part-number prefixes.
pub async fn list_part_number_prefixes(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let prefixes = pdm_db::list_part_number_prefixes(&state.pool, org).await?;
    Ok(serde_json::json!({ "prefixes": prefixes }).into())
}

/// POST /settings/part-number-prefixes — create or update a prefix (admin).
pub async fn upsert_part_number_prefix(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<PartNumberPrefixReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let category = body.category.trim();
    let prefix = body.prefix.trim();
    if category.is_empty() || prefix.is_empty() {
        return Err(AppError(PdmError::Validation(
            "category and prefix are required".into(),
        )));
    }
    let p = pdm_db::upsert_part_number_prefix(&state.pool, org, category, prefix).await?;
    Ok(serde_json::json!({ "prefix": p }).into())
}

/// DELETE /settings/part-number-prefixes/{category} — remove a prefix (admin).
pub async fn delete_part_number_prefix(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(category): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_admin(&authed)?;
    let org = require_org(&authed);
    let deleted = pdm_db::delete_part_number_prefix(&state.pool, org, &category).await?;
    Ok(serde_json::json!({ "deleted": deleted }).into())
}

#[derive(Deserialize)]
pub struct CreateUserReq {
    pub email: String,
    pub display_name: Option<String>,
    pub role: Option<String>,
    pub password: Option<String>,
    /// "staff" (the default) or "outside".
    pub kind: Option<String>,
}

/// The account kind and role for a new user. Staff get the role asked for, or editor. An outside
/// account always has the viewer role.
fn kind_and_role(body: &CreateUserReq) -> Result<(&str, &str), AppError> {
    let kind = body.kind.as_deref().unwrap_or("staff");
    match kind {
        "staff" => Ok((kind, body.role.as_deref().unwrap_or("editor"))),
        "outside" => match body.role.as_deref().unwrap_or("viewer") {
            "viewer" => Ok((kind, "viewer")),
            other => Err(AppError(PdmError::Validation(format!(
                "outside accounts have the viewer role, not '{other}'"
            )))),
        },
        other => Err(AppError(PdmError::Validation(format!(
            "invalid account kind '{other}'. Use staff or outside."
        )))),
    }
}

/// POST /users — admin creates a user in the current org (optional password).
pub async fn create_user_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateUserReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let (kind, role) = kind_and_role(&body)?;
    let display = body.display_name.as_deref().unwrap_or("");
    let password_given = body.password.as_deref().is_some_and(|p| !p.is_empty());
    let sign_in = new_account_sign_in(kind, state.oidc.is_some(), password_given)
        .map_err(|_| sso_no_password_refusal())?;
    let hash = match body.password.as_deref() {
        // A company sign-in account gets no password hash.
        _ if sign_in == "sso" => None,
        Some(pw) if pw.chars().nth(pdm_db::MAX_PASSWORD_CHARS).is_some() => {
            return Err(AppError(PdmError::BadRequest(
                "a password has at most 1024 characters".into(),
            )));
        }
        Some(pw) => {
            if let Some(problem) =
                pdm_core::password_problem(pw, &state.auth.password.rules, &body.email)
            {
                return Err(AppError(PdmError::Validation(problem)));
            }
            Some(pdm_db::hash_password(pw)?)
        }
        None => None,
    };
    let user = pdm_db::create_user_of_kind(
        &state.pool,
        org,
        &body.email,
        display,
        role,
        hash.as_deref(),
        kind,
        sign_in,
    )
    .await?;
    scim_relink_after_change(&state, org).await;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.created",
        "user",
        Some(user.id),
        Some(serde_json::json!({ "email": user.email, "role": role, "kind": kind, "sign_in": sign_in })),
    )
    .await?;
    Ok(serde_json::json!({ "user": user_answer(&state, &user).await?, "kind": kind }).into())
}

/// The answer when a password link needs the portal address first.
const PORTAL_ADDRESS_NEEDED: &str =
    "set the portal address in Settings > Mail first, because the link points to it";

/// POST /users/invite: create a user and mail them a one-time link to choose a password. The user
/// is made with no password. The link works for `PDM_INVITE_LINK_HOURS`.
pub async fn invite_user_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Json(body): Json<CreateUserReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let raw = pdm_db::get_mail_settings(&state.pool, org).await?;
    let mail = crate::mail::MailSettings::from_json(&raw);
    if !mail.configured() {
        return Err(AppError(PdmError::BadRequest(
            "mail server is not configured — set it in Settings".into(),
        )));
    }
    // The link needs the portal address. It is checked before the account exists, so a refusal
    // creates nothing.
    if mail.portal_link("").is_none() {
        return Err(AppError(PdmError::BadRequest(PORTAL_ADDRESS_NEEDED.into())));
    }
    // The secrets are opened before the account exists, so a refused key creates nothing.
    let sendable = crate::mail_oauth_routes::sendable(&state, org, &mail).await?;
    let (kind, role) = kind_and_role(&body)?;
    let display = body.display_name.as_deref().unwrap_or("");
    let org_name = org_name_of(&state, org).await?;
    // A staff invitation with company sign-in on makes a company sign-in account and mails a notice,
    // not a password link.
    let sign_in = new_account_sign_in(kind, state.oidc.is_some(), false)
        .map_err(|_| sso_no_password_refusal())?;
    let user = pdm_db::create_user_of_kind(
        &state.pool,
        org,
        &body.email,
        display,
        role,
        None,
        kind,
        sign_in,
    )
    .await?;
    scim_relink_after_change(&state, org).await;
    if sign_in == "sso" {
        let sent = mail_sso_notice(&state, &mail, &sendable, &user).await;
        record_invite(&state, org, admin.id, &user, role, kind, sent.is_ok()).await?;
        return match sent {
            Ok(()) => Ok(serde_json::json!({ "user": user, "kind": kind, "emailed": true }).into()),
            // The account exists already. The notice is the only mail, so the answer names the sign-in.
            Err(AppError(e)) => Err(AppError(PdmError::Internal(format!(
                "user created but the notice email failed: {e}. Fix mail in Settings. They can sign in with the company sign-in at the portal address."
            )))),
        };
    }
    // Making the link is not a mail step: a failure here keeps its own error.
    let (expires, link) =
        match new_password_link(&state, &mail, &user, "invite", Some(admin.id)).await {
            Ok(made) => made,
            Err(e) => {
                record_invite(&state, org, admin.id, &user, role, kind, false).await?;
                return Err(e);
            }
        };
    let (subject, text) = link_mail(&org_name, &user, "invite", expires, &link);
    let sent = crate::mail::send_mail(&sendable, &user.email, &subject, &text).await;
    record_invite(&state, org, admin.id, &user, role, kind, sent.is_ok()).await?;
    match sent {
        Ok(()) => Ok(serde_json::json!({ "user": user, "kind": kind, "emailed": true, "link_expires_at": expires }).into()),
        // Only the mail failed. The account exists already, so the answer says so and names the next step.
        Err(e) => Err(AppError(PdmError::Internal(format!(
            "user created but the invite email failed: {e}. Fix mail in Settings, then send a new link from Administration."
        )))),
    }
}

/// Mails a company sign-in account the notice that replaces a password link. The notice holds no
/// link and no password. `sendable` is resolved by the caller, as for links.
async fn mail_sso_notice(
    state: &AppState,
    mail: &crate::mail::MailSettings,
    sendable: &crate::mail::SendableMail,
    user: &pdm_core::User,
) -> Result<(), AppError> {
    let portal = mail
        .portal_link("")
        .map(|l| l.trim_end_matches('#').to_string())
        .unwrap_or_default();
    let button = state.oidc.as_ref().map_or_else(
        || crate::oidc_config::DEFAULT_BUTTON.to_owned(),
        |s| s.config.button.clone(),
    );
    let name = match user.display_name.trim() {
        "" => user.email.as_str(),
        name => name,
    };
    let text = crate::mail::sso_invite_body(name, &portal, &button);
    crate::mail::send_mail(sendable, &user.email, "Your PDM account", &text).await?;
    Ok(())
}

/// The refusal for an account on the company sign-in that is given a password.
pub(crate) fn sso_account_refusal() -> AppError {
    AppError(PdmError::conflict_because(
        SSO_ACCOUNT_REASON,
        SSO_ACCOUNT_MESSAGE,
    ))
}

/// The refusal for a password sent with a new staff account while company sign-in is on.
fn sso_no_password_refusal() -> AppError {
    AppError(PdmError::conflict_because(
        SSO_NO_PASSWORD_REASON,
        SSO_NO_PASSWORD_MESSAGE,
    ))
}

/// `error.reason` of every refusal that says the account uses the company sign-in.
pub(crate) const SSO_ACCOUNT_REASON: &str = "sso_account";

/// The message of [`SSO_ACCOUNT_REASON`].
pub(crate) const SSO_ACCOUNT_MESSAGE: &str =
    "This account uses the company sign-in. Its password lives in the company account.";

/// `error.reason` for a password sent with a new staff account while company sign-in is on.
pub(crate) const SSO_NO_PASSWORD_REASON: &str = "sso_account_no_password";

/// The message of [`SSO_NO_PASSWORD_REASON`].
pub(crate) const SSO_NO_PASSWORD_MESSAGE: &str =
    "Staff accounts use the company sign-in. Leave the password empty.";

/// How a new account signs in. With company sign-in on, a staff account is `sso` and takes no
/// password. Any other account is `password`. `Err` holds the reason for a password given to a
/// company sign-in account.
pub(crate) fn new_account_sign_in(
    kind: &str,
    sso_on: bool,
    password_given: bool,
) -> Result<&'static str, &'static str> {
    if kind != "staff" || !sso_on {
        return Ok("password");
    }
    if password_given {
        return Err(SSO_NO_PASSWORD_REASON);
    }
    Ok("sso")
}

/// Runs the SCIM link rule for the organization after a change that can link a user: a user made
/// or invited, a user moved to the company sign-in, a confirmed company link. Does nothing when SCIM
/// is off or the organization is not the one `PDM_OIDC_ORG` names. A failure logs at warn and never
/// fails the request that made the change.
pub(crate) async fn scim_relink_after_change(state: &AppState, org: Uuid) {
    let Some(config) = state.scim.as_ref() else {
        return;
    };
    match pdm_db::find_org_id_by_name(&state.pool, &config.org_name).await {
        Ok(Some(scim_org)) if scim_org == org => {}
        Ok(_) => return,
        Err(_) => {
            tracing::warn!("SCIM link check skipped: the organization lookup failed");
            return;
        }
    }
    let issuer = config.issuer.clone();
    if crate::scim::scim_relink(&state.pool, org, Some(issuer.as_str()))
        .await
        .is_err()
    {
        tracing::warn!("SCIM link check failed after a user change");
    }
}

/// GET /scim/status (admin): whether leaver sync is on, the mirror rows with no PDM user, and the
/// active company sign-in users that no mirror row covers.
pub async fn scim_status_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_role(&authed, "admin")?;
    let org = require_org(&authed);
    // Off unless SCIM is on and the caller's org is the SCIM org (PDM_OIDC_ORG), so another org's
    // admin never sees this org's rows as uncovered.
    let Some(config) = state.scim.as_ref() else {
        return Ok(Json(serde_json::json!({ "enabled": false })));
    };
    match pdm_db::find_org_id_by_name(&state.pool, &config.org_name).await? {
        Some(scim_org) if scim_org == org => {}
        _ => return Ok(Json(serde_json::json!({ "enabled": false }))),
    }
    // The provider sends a change only when its own diff finds one, so the card links the rows first.
    scim_relink_after_change(&state, org).await;
    let unlinked = pdm_db::list_unlinked_scim_users(&state.pool, org).await?;
    let uncovered = pdm_db::list_uncovered_sso_users(&state.pool, org).await?;
    Ok(Json(scim_status_json(&unlinked, &uncovered)))
}

/// The answer of `GET /scim/status` when SCIM is on. No ids of mirror rows, only the fields the
/// admin page shows (uncovered users carry their PDM id).
fn scim_status_json(
    unlinked: &[pdm_db::ScimUser],
    uncovered: &[pdm_db::ScimUncoveredUser],
) -> serde_json::Value {
    let unlinked: Vec<serde_json::Value> = unlinked
        .iter()
        .map(|row| serde_json::json!({ "user_name": row.user_name, "email": row.email, "active": row.active }))
        .collect();
    let uncovered: Vec<serde_json::Value> = uncovered
        .iter()
        .map(|user| serde_json::json!({ "id": user.id, "email": user.email, "display_name": user.display_name }))
        .collect();
    serde_json::json!({ "enabled": true, "unlinked": unlinked, "uncovered": uncovered })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod scim_status_tests {
    use super::*;
    use chrono::Utc;

    #[test]
    fn status_lists_unlinked_rows_and_uncovered_users() {
        let now = Utc::now();
        let row = pdm_db::ScimUser {
            id: Uuid::new_v4(),
            org_id: Uuid::new_v4(),
            external_id: None,
            user_name: "jdoe".into(),
            email: Some("jdoe@example.test".into()),
            active: false,
            linked_user_id: None,
            created_at: now,
            updated_at: now,
        };
        let uncovered = pdm_db::ScimUncoveredUser {
            id: Uuid::new_v4(),
            email: "kim@example.test".into(),
            display_name: "Kim".into(),
        };
        let out = scim_status_json(&[row], &[uncovered]);
        assert_eq!(out["enabled"], true);
        assert_eq!(out["unlinked"][0]["user_name"], "jdoe");
        assert_eq!(out["unlinked"][0]["active"], false);
        assert!(out["unlinked"][0].get("id").is_none());
        assert_eq!(out["uncovered"][0]["display_name"], "Kim");
        assert!(out["uncovered"][0].get("id").is_some());
    }

    #[test]
    fn status_with_no_rows_has_empty_lists() {
        let out = scim_status_json(&[], &[]);
        assert_eq!(out["unlinked"].as_array().map(Vec::len), Some(0));
        assert_eq!(out["uncovered"].as_array().map(Vec::len), Some(0));
    }
}

/// The audit row of an invitation. `emailed` is false when the link or its mail failed.
async fn record_invite(
    state: &AppState,
    org: Uuid,
    admin: Uuid,
    user: &pdm_core::User,
    role: &str,
    kind: &str,
    emailed: bool,
) -> Result<(), AppError> {
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin),
        "",
        "user.invited",
        "user",
        Some(user.id),
        Some(serde_json::json!({ "email": user.email, "role": role, "kind": kind, "emailed": emailed })),
    )
    .await?;
    Ok(())
}

/// The organization's name for a mail. A missing one gives a generic name.
async fn org_name_of(state: &AppState, org: Uuid) -> Result<String, AppError> {
    Ok(pdm_db::get_org_by_id(&state.pool, org)
        .await?
        .map(|o| o.name)
        .unwrap_or_else(|| "your organization".into()))
}

/// A new link's token: 32 random bytes, hex encoded.
fn new_link_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// The SHA-256 of a link token, hex encoded. Only this is stored.
fn link_hash(token: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// A token as this server makes them: 64 hex characters. Anything else is unusable without a lookup.
fn well_formed_link_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// When a new link of this purpose stops working.
fn link_expiry(state: &AppState, purpose: &str) -> chrono::DateTime<chrono::Utc> {
    let now = chrono::Utc::now();
    if purpose == "invite" {
        now + chrono::Duration::hours(state.auth.invite_link_hours)
    } else {
        now + chrono::Duration::minutes(state.auth.reset_link_minutes)
    }
}

/// Store a new link for `user` and return when it stops working and the link itself. A new link
/// replaces the user's unused ones. The portal address must be set (see `PORTAL_ADDRESS_NEEDED`).
async fn new_password_link(
    state: &AppState,
    mail: &crate::mail::MailSettings,
    user: &pdm_core::User,
    purpose: &str,
    by: Option<Uuid>,
) -> Result<(chrono::DateTime<chrono::Utc>, String), AppError> {
    let token = new_link_token();
    let Some(link) = mail.portal_link(&format!("pw={token}")) else {
        return Err(AppError(PdmError::BadRequest(PORTAL_ADDRESS_NEEDED.into())));
    };
    let expires = link_expiry(state, purpose);
    pdm_db::create_password_link(
        &state.pool,
        user.id,
        user.org_id,
        purpose,
        &link_hash(&token),
        expires,
        by,
    )
    .await?;
    Ok((expires, link))
}

/// Make a one-time password link for `user` and mail it. Returns when it stops working.
async fn mail_password_link(
    state: &AppState,
    sendable: &crate::mail::SendableMail,
    user: &pdm_core::User,
    purpose: &str,
    by: Option<Uuid>,
) -> Result<chrono::DateTime<chrono::Utc>, AppError> {
    let org_name = org_name_of(state, user.org_id).await?;
    let (expires, link) =
        new_password_link(state, sendable.as_settings(), user, purpose, by).await?;
    let (subject, text) = link_mail(&org_name, user, purpose, expires, &link);
    crate::mail::send_mail(sendable, &user.email, &subject, &text).await?;
    Ok(expires)
}

/// The subject and text of a mail that carries a link of this purpose.
fn link_mail(
    org_name: &str,
    user: &pdm_core::User,
    purpose: &str,
    expires: chrono::DateTime<chrono::Utc>,
    link: &str,
) -> (String, String) {
    let until = expires.format("%Y-%m-%d %H:%M UTC").to_string();
    if purpose == "invite" {
        (
            format!("Invitation to {org_name} on Foundry PDM"),
            crate::mail::invite_link_body(org_name, &user.email, link, &until),
        )
    } else {
        (
            format!("Choose a new password for Foundry PDM ({org_name})"),
            crate::mail::reset_link_body(org_name, &user.email, link, &until),
        )
    }
}

#[derive(Deserialize)]
pub struct PasswordLinkReq {
    /// Mail the link (the default). `false` returns it, for the administrator to pass on by hand.
    pub send: Option<bool>,
}

/// POST /users/{user_id}/password-link: a one-time link for a user to choose a password (admin).
/// An invitation again for a user with no password yet, else a new-password link. The link is
/// mailed, or with `send: false` returned for the administrator to pass on. The link itself is
/// never logged or audited.
pub async fn create_password_link_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<PasswordLinkReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let target = pdm_db::get_user_by_id(&state.pool, user_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))?;
    if target.org_id != org {
        return Err(AppError(PdmError::Forbidden("user not in this org".into())));
    }
    // A password link lets its holder choose the password, so it is a password change.
    require_may_manage(admin, &target)?;
    // A company sign-in account has no password to choose, so no link is made.
    if pdm_db::get_user_sign_in(&state.pool, target.id)
        .await?
        .as_deref()
        == Some("sso")
    {
        return Err(sso_account_refusal());
    }
    if !target.active {
        return Err(AppError(PdmError::BadRequest(
            "the account is disabled. Enable it first".into(),
        )));
    }
    let purpose = if target
        .password_hash
        .as_deref()
        .is_some_and(|h| !h.is_empty())
    {
        "reset"
    } else {
        "invite"
    };
    let mail =
        crate::mail::MailSettings::from_json(&pdm_db::get_mail_settings(&state.pool, org).await?);
    let send = body.send.unwrap_or(true);
    let (expires, link) = if send {
        if !mail.configured() {
            return Err(AppError(PdmError::BadRequest(
                "mail is not configured. Set it in Settings".into(),
            )));
        }
        // The secrets are opened before the link row exists, so a refused key creates nothing.
        let sendable = crate::mail_oauth_routes::sendable(&state, org, &mail).await?;
        (
            mail_password_link(&state, &sendable, &target, purpose, Some(admin.id)).await?,
            None,
        )
    } else {
        let (expires, link) =
            new_password_link(&state, &mail, &target, purpose, Some(admin.id)).await?;
        (expires, Some(link))
    };
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.password_link_made",
        "user",
        Some(user_id),
        Some(serde_json::json!({ "purpose": purpose, "emailed": send })),
    )
    .await?;
    Ok(serde_json::json!({ "purpose": purpose, "emailed": send, "expires_at": expires, "link": link }).into())
}

#[derive(Deserialize)]
pub struct PasswordLinkCheckReq {
    pub token: String,
}

#[derive(Deserialize)]
pub struct PasswordLinkUseReq {
    pub token: String,
    pub password: String,
}

/// The usable link for a token. Each failed try counts against the client's address (and waits
/// once there are too many). Every other case gets the same `link_unusable` answer: unknown, used,
/// expired, replaced, or an account that is off.
async fn usable_link(
    state: &AppState,
    ip_key: Option<&str>,
    token: &str,
) -> Result<pdm_db::PasswordLinkFound, AppError> {
    crate::security::check_ip_locked(state, ip_key).await?;
    // A link of a company sign-in account is refused, also one made before the move. The link is
    // marked used, so it can't be tried again.
    if well_formed_link_token(token) {
        let hash = link_hash(token);
        if pdm_db::password_link_sign_in(&state.pool, &hash)
            .await?
            .as_deref()
            == Some("sso")
        {
            pdm_db::void_password_link(&state.pool, &hash).await?;
            return Err(sso_account_refusal());
        }
    }
    let found = if well_formed_link_token(token) {
        pdm_db::find_password_link(&state.pool, &link_hash(token)).await?
    } else {
        None
    };
    match found {
        Some(found) if found.active => Ok(found),
        _ => {
            crate::security::note_ip_failure(state, ip_key).await?;
            Err(AppError(PdmError::LinkUnusable))
        }
    }
}

/// Add `web_sessions_ended` to a password answer. It is set only when `PDM_PASSWORD_ENDS_SESSIONS`
/// is on, so the answer keeps its old shape otherwise.
pub(crate) fn with_web_sessions_ended(
    mut reply: serde_json::Value,
    web_sessions_ended: Option<u64>,
) -> serde_json::Value {
    if let Some(n) = web_sessions_ended {
        reply["web_sessions_ended"] = serde_json::json!(n);
    }
    reply
}

/// POST /auth/password-link/check: public. Says whose link this is and what it is for, for the
/// portal's page. Nothing else is said.
pub async fn password_link_check(
    State(state): State<AppState>,
    Extension(ip): Extension<crate::security::ClientIp>,
    Json(body): Json<PasswordLinkCheckReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let found = usable_link(
        &state,
        crate::security::link_ip_key(&ip).as_deref(),
        &body.token,
    )
    .await?;
    Ok(serde_json::json!({
        "email": found.email,
        "purpose": found.purpose,
        "password_min_length": state.auth.password.rules.min_chars,
    })
    .into())
}

/// POST /auth/password-link: public. Chooses a password with a one-time link. The password is
/// checked before the link is used, so a refused password leaves the link working. Using the link
/// sets the password, clears the user's sign-in throttle and ends the user's web sign-ins. It does
/// not sign in, so the person signs in with the new password.
pub async fn password_link_use(
    State(state): State<AppState>,
    Extension(ip): Extension<crate::security::ClientIp>,
    Json(body): Json<PasswordLinkUseReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let ip_key = crate::security::link_ip_key(&ip);
    let found = usable_link(&state, ip_key.as_deref(), &body.token).await?;
    // The same rule as `set_user_password_handler`.
    if body
        .password
        .chars()
        .nth(pdm_db::MAX_PASSWORD_CHARS)
        .is_some()
    {
        return Err(AppError(PdmError::BadRequest(
            "a password has at most 1024 characters".into(),
        )));
    }
    if let Some(problem) =
        pdm_core::password_problem(&body.password, &state.auth.password.rules, &found.email)
    {
        return Err(AppError(PdmError::Validation(problem)));
    }
    let hash = pdm_db::hash_password(&body.password)?;
    let (link, web_sessions_ended) =
        match pdm_db::use_password_link(&state.pool, &link_hash(&body.token), &hash).await? {
            pdm_db::PasswordLinkUse::Done {
                link,
                web_sessions_ended,
            } => (link, web_sessions_ended),
            // The link was used or expired between the check and this use.
            pdm_db::PasswordLinkUse::Unusable => {
                crate::security::note_ip_failure(&state, ip_key.as_deref()).await?;
                return Err(AppError(PdmError::LinkUnusable));
            }
            // The account moved to the company sign-in after the link was made.
            pdm_db::PasswordLinkUse::SsoAccount => return Err(sso_account_refusal()),
        };
    pdm_db::clear_sign_in_failures_for_user(&state.pool, link.org_id, &found.email).await?;
    // The link already ends the account's web sign-ins. The count is reported when the setting is on.
    let web_sessions_ended = state
        .auth
        .password
        .ends_sessions
        .then_some(web_sessions_ended);
    let detail = match web_sessions_ended {
        Some(n) => serde_json::json!({ "purpose": link.purpose, "web_sessions_ended": n }),
        None => serde_json::json!({ "purpose": link.purpose }),
    };
    pdm_db::record_audit(
        &state.pool,
        link.org_id,
        Some(link.user_id),
        "",
        "user.password_set_by_link",
        "user",
        Some(link.user_id),
        Some(detail),
    )
    .await?;
    Ok(with_web_sessions_ended(
        serde_json::json!({ "ok": true, "email": found.email }),
        web_sessions_ended,
    )
    .into())
}

#[derive(Deserialize)]
pub struct CreateTokenReq {
    pub name: Option<String>,
}

/// GET /users
pub async fn list_users_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let users = pdm_db::list_users(&state.pool, org).await?;
    // Each account with its kind, from one query for the whole list.
    let kinds = pdm_db::user_kinds(&state.pool, org).await?;
    // Each account's sign-in method and company link. Three queries for the whole list, not one
    // per user.
    let methods = pdm_db::sign_in_methods(&state.pool, org).await?;
    let identities = pdm_db::list_org_identities(&state.pool, org).await?;
    let caller_is_admin = authed.user.as_ref().is_some_and(|u| u.role == "admin");
    let users: Vec<serde_json::Value> = users
        .iter()
        .map(|u| {
            let mut v = serde_json::json!(u);
            let kind = kinds
                .iter()
                .find(|(id, _)| *id == u.id)
                .map(|(_, k)| k.as_str());
            let sign_in = methods
                .iter()
                .find(|(id, _)| *id == u.id)
                .map_or("password", |(_, m)| m.as_str());
            let links: Vec<pdm_db::UserIdentity> = identities
                .iter()
                .filter(|i| i.user_id == u.id)
                .cloned()
                .collect();
            if let Some(o) = v.as_object_mut() {
                o.insert("kind".into(), serde_json::json!(kind));
                o.extend(sign_in_fields(sign_in, &links));
            }
            hide_sso_link_fields(&mut v, caller_is_admin);
            v
        })
        .collect();
    Ok(serde_json::json!({ "users": users }).into())
}

/// POST /users/{user_id}/password — set a user's password (admin).
pub async fn set_user_password_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<SetPasswordReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let target = pdm_db::get_user_by_id(&state.pool, user_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))?;
    if target.org_id != org {
        return Err(AppError(PdmError::Forbidden("user not in this org".into())));
    }
    require_may_manage(admin, &target)?;
    // An account on the company sign-in gets no password from an admin.
    if pdm_db::get_user_sign_in(&state.pool, user_id)
        .await?
        .as_deref()
        == Some("sso")
    {
        return Err(sso_account_refusal());
    }
    if body
        .password
        .chars()
        .nth(pdm_db::MAX_PASSWORD_CHARS)
        .is_some()
    {
        return Err(AppError(PdmError::BadRequest(
            "a password has at most 1024 characters".into(),
        )));
    }
    if let Some(problem) =
        pdm_core::password_problem(&body.password, &state.auth.password.rules, &target.email)
    {
        return Err(AppError(PdmError::Validation(problem)));
    }
    let hash = pdm_db::hash_password(&body.password)?;
    if !pdm_db::set_user_password(&state.pool, user_id, &hash).await? {
        return Err(sso_account_refusal());
    }
    // A new password voids the links sent before it.
    let links_voided = pdm_db::void_password_links(&state.pool, user_id).await?;
    // A new password ends a sign-in wait or hold on the account.
    let sign_in_cleared =
        pdm_db::clear_sign_in_failures_for_user(&state.pool, org, &target.email).await?;
    // The admin's own session stays. The account's other web sign-ins end, when the setting is on.
    let web_sessions_ended = if state.auth.password.ends_sessions {
        Some(pdm_db::delete_web_sessions(&state.pool, user_id, Some(authed.token_id)).await?)
    } else {
        None
    };
    let mut detail =
        serde_json::json!({ "sign_in_cleared": sign_in_cleared, "links_voided": links_voided });
    if let Some(n) = web_sessions_ended {
        detail["web_sessions_ended"] = serde_json::json!(n);
    }
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.password_set",
        "user",
        Some(user_id),
        Some(detail),
    )
    .await?;
    Ok(with_web_sessions_ended(serde_json::json!({ "ok": true }), web_sessions_ended).into())
}

/// DELETE /users/{user_id}/sign-in-lock: clear a user's failed sign-ins and any wait or hold they
/// caused (admin). `cleared` is false when there was nothing to clear.
pub async fn clear_sign_in_lock_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let target = pdm_db::get_user_by_id(&state.pool, user_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))?;
    if target.org_id != org {
        return Err(AppError(PdmError::Forbidden("user not in this org".into())));
    }
    require_may_manage(admin, &target)?;
    let cleared = pdm_db::clear_sign_in_failures_for_user(&state.pool, org, &target.email).await?;
    if cleared {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(admin.id),
            "",
            "user.sign_in_cleared",
            "user",
            Some(user_id),
            None,
        )
        .await?;
    }
    Ok(serde_json::json!({ "cleared": cleared }).into())
}

#[derive(Deserialize)]
pub struct UpdateUserReq {
    pub display_name: Option<String>,
    pub role: Option<String>,
    pub active: Option<bool>,
}

/// PUT /users/{user_id} — admin edits a user's name, role, and active state.
pub async fn update_user_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<UpdateUserReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let target = pdm_db::get_user_by_id(&state.pool, user_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))?;
    if target.org_id != org {
        return Err(AppError(PdmError::Forbidden("user not in this org".into())));
    }
    require_may_manage(admin, &target)?;
    let role = body.role.as_deref().unwrap_or(&target.role);
    if !matches!(role, "viewer" | "operator" | "editor" | "admin") {
        return Err(AppError(PdmError::Validation(format!(
            "invalid role '{role}'"
        ))));
    }
    // An outside account has the viewer role only.
    if role != "viewer"
        && pdm_db::user_kind(&state.pool, user_id).await?.as_deref() != Some("staff")
    {
        return Err(AppError(PdmError::Validation(
            "outside accounts have the viewer role. Make the account staff first.".into(),
        )));
    }
    let display = body.display_name.as_deref().unwrap_or(&target.display_name);
    let active = body.active.unwrap_or(target.active);
    let user = pdm_db::update_user_requested(
        &state.pool,
        org,
        user_id,
        display,
        role,
        active,
        state.oidc.is_some(),
        body.active,
    )
    .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.updated",
        "user",
        Some(user_id),
        Some(serde_json::json!({ "display_name": display, "role": role, "active": active })),
    )
    .await?;
    Ok(serde_json::json!({ "user": user_answer(&state, &user).await? }).into())
}

#[derive(Deserialize)]
pub struct SetKindReq {
    pub kind: String,
}

/// PUT /users/{user_id}/kind: make an account staff or outside (admin). An outside account gets
/// the viewer role and sees only the projects it is a member of, which is none at first. A staff
/// account loses its memberships and sees every project. An administrator cannot change the kind
/// of their own account.
pub async fn set_user_kind_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<SetKindReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    if admin.id == user_id {
        return Err(AppError(PdmError::Validation(
            "An administrator cannot change the kind of their own account.".into(),
        )));
    }
    let target = pdm_db::get_user_by_id(&state.pool, user_id)
        .await?
        .filter(|u| u.org_id == org)
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))?;
    require_may_manage(admin, &target)?;
    // A host admin's account stays staff, because a host admin must be an active administrator.
    // Revoke host admin first.
    if target.is_host_admin && body.kind == "outside" {
        return Err(AppError(PdmError::Validation(
            "A host admin's account stays staff. Revoke host admin first.".into(),
        )));
    }
    // An account that signs in through the company must move back to a password first with
    // pdm-cli. An outside account always has a password.
    if body.kind == "outside"
        && pdm_db::get_user_sign_in(&state.pool, user_id)
            .await?
            .as_deref()
            == Some("sso")
    {
        return Err(AppError(PdmError::Conflict(
            "Move this user back to a password with pdm-cli first.".into(),
        )));
    }
    let user =
        pdm_db::set_user_kind(&state.pool, org, user_id, &body.kind, state.oidc.is_some()).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.kind_changed",
        "user",
        Some(user_id),
        Some(serde_json::json!({ "kind": body.kind, "role": user.role })),
    )
    .await?;
    Ok(Json(
        serde_json::json!({ "user": user_answer(&state, &user).await?, "kind": body.kind }),
    ))
}

/// Why `PUT /users/{user_id}/sign-in` refuses a move (see [`sign_in_move`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SignInRefusal {
    /// The requested value is neither `sso` nor `password`.
    Value,
    /// Only pdm-cli moves a user back to a password.
    Password,
    /// Company sign-in is off on this server.
    SsoOff,
    /// Outside accounts always sign in with a password.
    Outside,
}

/// What `PUT /users/{user_id}/sign-in` does with a request: `Ok(true)` moves the user to the
/// company sign-in, `Ok(false)` finds the user there already.
pub(crate) fn sign_in_move(
    kind: &str,
    current: &str,
    requested: &str,
    sso_on: bool,
) -> Result<bool, SignInRefusal> {
    match requested {
        "sso" => {}
        "password" => return Err(SignInRefusal::Password),
        _ => return Err(SignInRefusal::Value),
    }
    if !sso_on {
        return Err(SignInRefusal::SsoOff);
    }
    if kind != "staff" {
        return Err(SignInRefusal::Outside);
    }
    Ok(current != "sso")
}

/// The company link of a user from its identity rows (`confirmed` per row): `none` with no row,
/// `pending` when a row is not confirmed yet, else `linked`.
pub(crate) fn sso_link_state(confirmed: &[bool]) -> &'static str {
    if confirmed.is_empty() {
        "none"
    } else if confirmed.iter().any(|c| !c) {
        "pending"
    } else {
        "linked"
    }
}

/// The company-link fields of an answer. Only an admin may see them, because they hold emails and
/// subjects of other people's accounts.
const SSO_LINK_FIELDS: [&str; 4] = [
    "sso_link",
    "sso_link_email",
    "sso_link_subject",
    "sso_link_created_at",
];

/// Removes the company-link fields from an answer unless the caller is an admin. `sign_in` stays.
pub(crate) fn hide_sso_link_fields(v: &mut serde_json::Value, caller_is_admin: bool) {
    if caller_is_admin {
        return;
    }
    if let Some(o) = v.as_object_mut() {
        for field in SSO_LINK_FIELDS {
            o.remove(field);
        }
    }
}

/// The sign-in fields of an admin answer: the method, the link state, and the first link's email
/// at link time, subject and creation time (null when there is no link).
fn sign_in_fields(
    sign_in: &str,
    links: &[pdm_db::UserIdentity],
) -> serde_json::Map<String, serde_json::Value> {
    let confirmed: Vec<bool> = links.iter().map(|l| l.confirmed_at.is_some()).collect();
    let first = links.first();
    let mut m = serde_json::Map::new();
    m.insert("sign_in".into(), serde_json::json!(sign_in));
    m.insert(
        "sso_link".into(),
        serde_json::json!(sso_link_state(&confirmed)),
    );
    m.insert(
        "sso_link_email".into(),
        serde_json::json!(first.map(|l| l.email_at_link.as_str())),
    );
    m.insert(
        "sso_link_subject".into(),
        serde_json::json!(first.map(|l| l.subject.as_str())),
    );
    m.insert(
        "sso_link_created_at".into(),
        serde_json::json!(first.map(|l| l.created_at)),
    );
    m
}

/// One user as an admin answer: the account JSON with its sign-in fields.
async fn user_answer(state: &AppState, user: &User) -> Result<serde_json::Value, AppError> {
    let sign_in = pdm_db::get_user_sign_in(&state.pool, user.id)
        .await?
        .unwrap_or_else(|| "password".into());
    let links = pdm_db::list_user_identities(&state.pool, user.id).await?;
    let mut v = serde_json::json!(user);
    if let Some(o) = v.as_object_mut() {
        o.extend(sign_in_fields(&sign_in, &links));
    }
    Ok(v)
}

/// The user with this id in the caller's organization. An unknown user and one in another
/// organization both answer 404, so ids can't be probed across organizations.
async fn org_user(state: &AppState, org: Uuid, user_id: Uuid) -> Result<User, AppError> {
    pdm_db::get_user_by_id(&state.pool, user_id)
        .await?
        .filter(|u| u.org_id == org)
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))
}

#[derive(Deserialize)]
pub struct SetSignInReq {
    pub sign_in: String,
}

/// PUT /users/{user_id}/sign-in: moves a staff account to the company sign-in (admin). Only
/// pdm-cli moves an account back to a password (`pdm-cli set-sign-in`).
pub async fn set_sign_in_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<SetSignInReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?.clone();
    let org = require_org(&authed);
    let target = org_user(&state, org, user_id).await?;
    require_may_manage(&admin, &target)?;
    if admin.id == user_id {
        return Err(AppError(PdmError::Conflict(
            pdm_db::SELF_SSO_MESSAGE.into(),
        )));
    }
    let facts = pdm_db::get_user_sso_facts(&state.pool, user_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))?;
    let moved = match sign_in_move(
        &facts.kind,
        &facts.sign_in,
        &body.sign_in,
        state.oidc.is_some(),
    ) {
        Ok(moved) => moved,
        Err(SignInRefusal::Value) => {
            return Err(AppError(PdmError::Validation(
                "sign_in must be 'sso' or 'password'".into(),
            )));
        }
        Err(SignInRefusal::Password) => {
            return Err(AppError(PdmError::Forbidden(
                "Only pdm-cli on the server can move a user back to a password.".into(),
            )));
        }
        Err(SignInRefusal::SsoOff) => {
            return Err(AppError(PdmError::Conflict(
                "Company sign-in is off on this server.".into(),
            )));
        }
        Err(SignInRefusal::Outside) => {
            return Err(AppError(PdmError::Conflict(
                "Only staff accounts can use the company sign-in. Outside accounts use a password."
                    .into(),
            )));
        }
    };
    // Runs also when the account is already on the company sign-in, so a stale hash, an open link
    // or a web token is always cleaned. It refuses a move that would leave no admin on a password.
    let cleared = pdm_db::move_user_to_sso_guarded(&state.pool, user_id).await?;
    scim_relink_after_change(&state, org).await;
    if moved || cleared.changed {
        pdm_db::record_audit(
            &state.pool,
            org,
            Some(admin.id),
            "",
            "user.sign_in_method",
            "user",
            Some(user_id),
            Some(serde_json::json!({ "from": facts.sign_in, "to": "sso", "sessions_ended": cleared.sessions_ended })),
        )
        .await?;
    }
    Ok(Json(serde_json::json!({
        "user": user_answer(&state, &target).await?,
        "sessions_ended": cleared.sessions_ended,
    })))
}

/// POST /users/{user_id}/sso-link/confirm: an admin confirms the company link that a pending
/// sign-in made (admin). The confirming admin may not be the user.
pub async fn confirm_sso_link_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?.clone();
    let org = require_org(&authed);
    let target = org_user(&state, org, user_id).await?;
    if admin.id == user_id {
        return Err(AppError(PdmError::Forbidden(
            "an administrator can't confirm their own company sign-in link".into(),
        )));
    }
    require_may_manage(&admin, &target)?;
    let pending = pdm_db::list_user_identities(&state.pool, user_id)
        .await?
        .into_iter()
        .find(|i| i.confirmed_at.is_none())
        .ok_or_else(|| {
            AppError(PdmError::NotFound(format!(
                "no pending company sign-in link for user {user_id}"
            )))
        })?;
    if !pdm_db::confirm_user_identity(&state.pool, pending.id, admin.id).await? {
        return Err(AppError(PdmError::Conflict(
            "the company sign-in link is no longer pending: reload the user list".into(),
        )));
    }
    scim_relink_after_change(&state, org).await;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.sso_link_confirmed",
        "user",
        Some(user_id),
        None,
    )
    .await?;
    Ok(Json(
        serde_json::json!({ "user": user_answer(&state, &target).await? }),
    ))
}

/// DELETE /users/{user_id}/sso-link: removes every company sign-in link of a user (admin). The
/// next company sign-in makes a new link by email. No link: 404.
pub async fn remove_sso_link_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?.clone();
    let org = require_org(&authed);
    let target = org_user(&state, org, user_id).await?;
    require_may_manage(&admin, &target)?;
    if pdm_db::list_user_identities(&state.pool, user_id)
        .await?
        .is_empty()
    {
        return Err(AppError(PdmError::NotFound(format!(
            "no company sign-in link for user {user_id}"
        ))));
    }
    let removed = pdm_db::delete_user_identities(&state.pool, user_id).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.sso_link_removed",
        "user",
        Some(user_id),
        Some(serde_json::json!({ "removed": removed })),
    )
    .await?;
    Ok(Json(
        serde_json::json!({ "removed": removed, "user": user_answer(&state, &target).await? }),
    ))
}

#[derive(Deserialize)]
pub struct HostAdminReq {
    pub host_admin: bool,
}

/// PUT /users/{user_id}/host-admin — grant or revoke host admin (host admin only). The user
/// may be in any organization; only an active admin can be granted it, and the last host
/// admin cannot be revoked. Recorded in the audit log of the user's organization (and of the
/// caller's, when that is another one).
pub async fn set_host_admin_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<HostAdminReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let host = require_host_admin(&authed)?.clone();
    // An outside account can't be a host admin. The database refuses it too.
    if body.host_admin
        && pdm_db::user_kind(&state.pool, user_id)
            .await?
            .is_some_and(|k| k != "staff")
    {
        return Err(AppError(PdmError::BadRequest(
            "an outside account can't be a host administrator".into(),
        )));
    }
    let (user, changed) =
        pdm_db::set_host_admin(&state.pool, user_id, body.host_admin, state.oidc.is_some()).await?;
    if changed {
        let action = if body.host_admin {
            "user.host_admin_granted"
        } else {
            "user.host_admin_revoked"
        };
        let detail = serde_json::json!({ "email": user.email });
        let mut orgs = vec![user.org_id];
        if host.org_id != user.org_id {
            orgs.push(host.org_id);
        }
        for org in orgs {
            pdm_db::record_audit(
                &state.pool,
                org,
                Some(host.id),
                "",
                action,
                "user",
                Some(user.id),
                Some(detail.clone()),
            )
            .await?;
        }
    }
    Ok(serde_json::json!({ "user": user_answer(&state, &user).await? }).into())
}

/// GET /host-admins — every host admin on the server and their organization (host admin only).
pub async fn list_host_admins_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_host_admin(&authed)?;
    let rows = pdm_db::list_host_admins(&state.pool).await?;
    let host_admins: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(u, org_name)| {
            serde_json::json!({
                "id": u.id,
                "email": u.email,
                "display_name": u.display_name,
                "org_id": u.org_id,
                "org_name": org_name,
                "active": u.active,
            })
        })
        .collect();
    Ok(serde_json::json!({ "host_admins": host_admins }).into())
}

/// POST /users/{user_id}/tokens — admin creates an API token for a user.
pub async fn create_token_handler(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<CreateTokenReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let admin = require_role(&authed, "admin")?;
    let org = require_org(&authed);
    let target = pdm_db::get_user_by_id(&state.pool, user_id)
        .await?
        .ok_or_else(|| AppError(PdmError::NotFound(format!("user {user_id}"))))?;
    if target.org_id != org {
        return Err(AppError(PdmError::Forbidden("user not in this org".into())));
    }
    require_may_manage(admin, &target)?;
    let token_value = format!("pdm_{}", Uuid::new_v4());
    let hash = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(token_value.as_bytes());
        hex::encode(h.finalize())
    };
    let name = body.name.as_deref().unwrap_or("api-token");
    let _tok =
        pdm_db::create_token(&state.pool, org, Some(user_id), name, &hash, "full", None).await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(admin.id),
        "",
        "user.token_created",
        "user",
        Some(user_id),
        Some(serde_json::json!({ "token_name": name })),
    )
    .await?;
    Ok(serde_json::json!({ "token": token_value, "user_id": user_id }).into())
}

#[cfg(test)]
mod password_link_tests {
    use super::{link_hash, new_link_token, well_formed_link_token};

    #[test]
    fn a_link_token_is_64_hex_characters_and_only_its_hash_is_kept() {
        let token = new_link_token();
        assert!(well_formed_link_token(&token), "{token}");
        assert_ne!(new_link_token(), token, "each link is new");
        let hash = link_hash(&token);
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, token, "the stored value is not the token");
        assert_eq!(
            link_hash(&token),
            hash,
            "the same token gives the same hash"
        );
        assert_ne!(link_hash(&new_link_token()), hash);
    }

    #[test]
    fn a_token_that_is_not_64_hex_characters_is_refused_before_any_lookup() {
        assert!(!well_formed_link_token(""));
        assert!(!well_formed_link_token(&"a".repeat(63)));
        assert!(!well_formed_link_token(&"a".repeat(65)));
        assert!(!well_formed_link_token(&format!("{}g", "a".repeat(63))));
        assert!(well_formed_link_token(&"0f".repeat(32)));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod sso_admin_tests {
    use super::{SignInRefusal, hide_sso_link_fields, sign_in_move, sso_link_state};

    #[test]
    fn non_admins_do_not_see_the_company_link() {
        let full = serde_json::json!({
            "id": "x", "sign_in": "sso", "sso_link": "linked", "sso_link_email": "a@b.c",
            "sso_link_subject": "s", "sso_link_created_at": "2026-11-30T00:00:00Z"
        });
        let mut admin = full.clone();
        hide_sso_link_fields(&mut admin, true);
        assert_eq!(admin, full, "an admin sees every field");
        let mut viewer = full;
        hide_sso_link_fields(&mut viewer, false);
        assert_eq!(viewer, serde_json::json!({ "id": "x", "sign_in": "sso" }));
    }

    #[test]
    fn sign_in_move_follows_the_rules() {
        // Moving a staff user to the company sign-in, with SSO on.
        assert_eq!(sign_in_move("staff", "password", "sso", true), Ok(true));
        // Already there: nothing changes.
        assert_eq!(sign_in_move("staff", "sso", "sso", true), Ok(false));
        // Back to a password is pdm-cli's job, whatever else holds.
        assert_eq!(
            sign_in_move("staff", "sso", "password", true),
            Err(SignInRefusal::Password)
        );
        assert_eq!(
            sign_in_move("staff", "sso", "password", false),
            Err(SignInRefusal::Password)
        );
        // SSO off refuses a move to sso.
        assert_eq!(
            sign_in_move("staff", "password", "sso", false),
            Err(SignInRefusal::SsoOff)
        );
        // Outside accounts always use a password.
        assert_eq!(
            sign_in_move("outside", "password", "sso", true),
            Err(SignInRefusal::Outside)
        );
        // Any other value is refused.
        assert_eq!(
            sign_in_move("staff", "password", "saml", true),
            Err(SignInRefusal::Value)
        );
        assert_eq!(
            sign_in_move("staff", "password", "", true),
            Err(SignInRefusal::Value)
        );
    }

    #[test]
    fn sso_link_state_from_identity_rows() {
        assert_eq!(sso_link_state(&[]), "none");
        assert_eq!(sso_link_state(&[true]), "linked");
        assert_eq!(sso_link_state(&[false]), "pending");
        // A pending row among confirmed ones still shows as pending.
        assert_eq!(sso_link_state(&[true, false]), "pending");
        assert_eq!(sso_link_state(&[true, true]), "linked");
    }

    #[test]
    fn package_formats_are_validated_and_deduplicated() {
        let s = |v: &[&str]| -> Vec<String> { v.iter().map(|x| x.to_string()).collect() };
        // An empty or missing list means the native files.
        assert_eq!(
            super::super::package_formats(&s(&[])).unwrap(),
            vec!["native"]
        );
        // Known formats pass, in the order asked, duplicates dropped.
        assert_eq!(
            super::super::package_formats(&s(&["dxf", "native", "dxf", "step", "pdf"])).unwrap(),
            vec!["dxf", "native", "step", "pdf"]
        );
        // Case and surrounding space do not matter.
        assert_eq!(
            super::super::package_formats(&s(&[" STEP "])).unwrap(),
            vec!["step"]
        );
        // An unknown format is refused, naming it.
        let err = match super::super::package_formats(&s(&["stp"])) {
            Ok(_) => panic!("an unknown format must be refused"),
            Err(e) => e.0.to_string(),
        };
        assert!(err.contains("stp"), "the message names the format: {err}");
        assert!(super::super::package_formats(&s(&[""])).is_err());
    }

    #[test]
    fn package_rebuilt_texts_only_for_a_generated_flat_pattern_with_a_changed_body() {
        let both = serde_json::json!({
            "rebuilt_differently": ["Panel moved", "Sketch1 moved"],
            "rebuilt_bodies": ["Panel moved"]
        });
        assert_eq!(
            super::super::package_rebuilt_texts("generated", &both),
            Some((
                vec!["Panel moved".to_string(), "Sketch1 moved".to_string()],
                vec!["Panel moved".to_string()]
            ))
        );
        // A hand-attached DXF never carries the texts.
        assert_eq!(super::super::package_rebuilt_texts("uploaded", &both), None);
        // Texts about sketches only: no changed body.
        let sketch_only = serde_json::json!({
            "rebuilt_differently": ["Sketch1 moved"],
            "rebuilt_bodies": []
        });
        assert_eq!(
            super::super::package_rebuilt_texts("generated", &sketch_only),
            None
        );
        // No texts at all.
        assert_eq!(
            super::super::package_rebuilt_texts("generated", &serde_json::json!({})),
            None
        );
    }

    #[test]
    fn package_version_policy_reads_latest_and_released() {
        assert_eq!(super::super::package_released_only(None).unwrap(), false);
        assert_eq!(
            super::super::package_released_only(Some("")).unwrap(),
            false
        );
        assert_eq!(
            super::super::package_released_only(Some("latest")).unwrap(),
            false
        );
        assert_eq!(
            super::super::package_released_only(Some(" Released ")).unwrap(),
            true
        );
        assert!(super::super::package_released_only(Some("head")).is_err());
    }

    #[test]
    fn cam_pools_list_the_tools_of_the_runners_that_are_online() {
        let now = chrono::Utc::now();
        let report = |pool: &str, minutes: i64, tools: serde_json::Value| pdm_db::CamRunnerReport {
            pool: pool.into(),
            runner_id: format!("{pool}-{minutes}"),
            tools: (!tools.is_null()).then_some(tools),
            last_seen: now - chrono::Duration::minutes(minutes),
        };
        // Newest first, as the database gives them. The template of "cam" changed since the
        // agent's earlier start, and nobody has run "old" for two hours.
        let pools = super::super::cam_pools(
            &[
                report(
                    "cam",
                    1,
                    serde_json::json!([{"name": "A", "diameter": 10.0}]),
                ),
                report(
                    "cam",
                    5,
                    serde_json::json!([{"name": "A", "diameter": 6.0}, {"name": "B", "diameter": 4.0}]),
                ),
                report(
                    "cam",
                    60,
                    serde_json::json!([{"name": "Gone", "diameter": 3.0}]),
                ),
                report("old", 120, serde_json::Value::Null),
                report(
                    "old",
                    130,
                    serde_json::json!([{"name": "C", "diameter": 8.0}]),
                ),
                report(
                    "old",
                    140,
                    serde_json::json!([{"name": "Gone", "diameter": 3.0}]),
                ),
            ],
            now,
        );
        assert_eq!(pools[0]["pool"], "cam");
        assert_eq!(pools[0]["online"], true);
        assert_eq!(
            pools[0]["tools"],
            serde_json::json!([{"name": "A", "diameter": 10.0}, {"name": "B", "diameter": 4.0}])
        );
        assert_eq!(pools[1]["online"], false);
        assert_eq!(
            pools[1]["tools"],
            serde_json::json!([{"name": "C", "diameter": 8.0}])
        );
    }

    #[test]
    fn package_safe_names_hold_the_path_together() {
        assert_eq!(
            super::super::package_safe_name("BRK-001", "item"),
            "BRK-001"
        );
        // The characters a path cannot hold become underscores.
        assert_eq!(
            super::super::package_safe_name("a/b\\c:d", "item"),
            "a_b_c_d"
        );
        // An empty or traversal name falls back.
        assert_eq!(super::super::package_safe_name("", "item"), "item");
        assert_eq!(super::super::package_safe_name("..", "item"), "item");
        assert_eq!(super::super::package_safe_name("  ", "item"), "item");
    }
}
