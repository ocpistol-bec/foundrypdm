//! Authentication routes.

use super::common::*;

#[derive(Deserialize)]
pub struct LoginReq {
    pub username: String,
    pub password: String,
    pub org: Option<String>,
}

/// POST /auth/login — username/password login; issues a fresh web sign-in token, which ends
/// after an idle spell or at its lifetime (see `SessionLimits`).
///
/// The account's slot is taken before the password is checked, so attempts sent together cannot
/// all be checked before the first failure counts. An email in two organizations, with no
/// organization named, gets the answer that it exists in several (upstream's answer). Otherwise an
/// unknown account, an inactive one and one with no password get the same answer and the same
/// password-hashing work as a wrong password (see `security`).
pub async fn login(
    State(state): State<AppState>,
    Extension(ip): Extension<crate::security::ClientIp>,
    Json(body): Json<LoginReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    use crate::security::{self, FailureOutcome};
    let bad_credentials = AppError(PdmError::BadCredentials);
    let ip_key = security::ip_key(&ip);
    // A username or organization name too long for any account is not looked up. It counts
    // against the address only.
    let org_name_too_long = body
        .org
        .as_ref()
        .is_some_and(|o| o.len() > security::MAX_ORG_NAME_BYTES);
    if body.username.len() > security::MAX_USERNAME_BYTES || org_name_too_long {
        security::check_ip_locked(&state, ip_key.as_deref()).await?;
        security::note_ip_failure(&state, ip_key.as_deref()).await?;
        return Err(bad_credentials);
    }
    security::check_ip_locked(&state, ip_key.as_deref()).await?;
    // The key is built from what the request states, so it never shows whether an account exists.
    let org = match &body.org {
        Some(org_name) => pdm_db::get_org_by_name(&state.pool, org_name).await?,
        None => None,
    };
    let key = match (&body.org, &org) {
        (None, _) => pdm_db::sign_in_key(&body.username, None),
        (Some(_), Some(org)) => pdm_db::sign_in_key(&body.username, Some(org.id)),
        (Some(org_name), None) => pdm_db::sign_in_key_org_name(&body.username, org_name),
    };
    // The account's slot is taken before any lookup or check. Attempts that arrive together take turns.
    let outcome = security::take_slot(&state, &key).await?;
    // A password longer than any we check is wrong. It is not looked up or hashed.
    let too_long = body
        .password
        .chars()
        .nth(pdm_db::MAX_PASSWORD_CHARS)
        .is_some();
    // The sign-in method comes in the same row as the account. An account on the company sign-in
    // has no password to check, so it takes the same path as an unknown account (see below).
    let mut users = if too_long {
        Vec::new()
    } else {
        pdm_db::get_login_candidates(&state.pool, &body.username).await?
    };
    if !too_long {
        match (&body.org, &org) {
            (None, _) if users.len() > 1 => {
                // Upstream's answer, kept. It is given before the password is checked, and it
                // counts against the address.
                security::note_ip_failure(&state, ip_key.as_deref()).await?;
                return Err(AppError(PdmError::BadRequest(format!(
                    "email '{}' exists in {} organizations; pass \"org\" to pick one",
                    body.username,
                    users.len()
                ))));
            }
            (None, _) => {}
            (Some(_), Some(org)) => users.retain(|c| c.user.org_id == org.id),
            (Some(_), None) => users.clear(),
        }
    }
    let known = users.into_iter().next();
    let company_sign_in = known.as_ref().is_some_and(|c| c.sign_in == "sso");
    let usable_hash = known
        .as_ref()
        .filter(|c| c.user.active && !company_sign_in)
        .and_then(|c| c.user.password_hash.as_deref())
        .filter(|h| !h.is_empty());
    let verified = if too_long {
        false
    } else {
        match usable_hash {
            Some(hash) => pdm_db::verify_password(&body.password, hash)?,
            None => {
                // The same work as a real check, so the time does not show whether the account exists.
                let _ = pdm_db::verify_password(&body.password, security::dummy_hash());
                false
            }
        }
    };
    let user = match (verified, known) {
        (true, Some(candidate)) => candidate.user,
        (_, known) => {
            security::note_ip_failure(&state, ip_key.as_deref()).await?;
            let event = match &outcome {
                FailureOutcome::Counted => None,
                FailureOutcome::Locked { secs, failures } => Some((
                    "user.sign_in_locked",
                    serde_json::json!({ "failures": failures, "wait_secs": secs }),
                )),
                FailureOutcome::Held { failures } => Some((
                    "user.sign_in_held",
                    serde_json::json!({ "failures": failures }),
                )),
            };
            // The audit row is written in the background, so a known account gets the same answer
            // and the same time as an unknown one. A failed write is logged, not returned.
            if let (Some(c), Some((action, detail))) = (&known, event) {
                let u = &c.user;
                let pool = state.pool.clone();
                let (org_id, user_id) = (u.org_id, u.id);
                tokio::spawn(async move {
                    if let Err(e) = pdm_db::record_audit(
                        &pool,
                        org_id,
                        None,
                        "",
                        action,
                        "user",
                        Some(user_id),
                        Some(detail),
                    )
                    .await
                    {
                        tracing::warn!(error = %e, "sign-in throttle: audit row not written");
                    }
                });
            }
            return Err(bad_credentials);
        }
    };
    // Only the key this request used is cleared. The no-organization key may be shared with
    // another organization's user who has the same email.
    pdm_db::clear_sign_in_failures(&state.pool, &key).await?;

    let token_value = format!("pdm_{}", Uuid::new_v4());
    let token_hash = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(token_value.as_bytes());
        hex::encode(h.finalize())
    };
    // A web sign-in, which ends after an idle spell or at its lifetime (unlike API tokens).
    // The session is made only while the account can still sign in with its password. A move to the
    // company sign-in that committed after the check above refuses here, as a wrong password does.
    if !pdm_db::create_web_session_token_if(
        &state.pool,
        user.org_id,
        user.id,
        &token_hash,
        "password",
    )
    .await?
    {
        security::note_ip_failure(&state, ip_key.as_deref()).await?;
        return Err(bad_credentials);
    }
    let org = pdm_db::get_org_by_id(&state.pool, user.org_id)
        .await?
        .ok_or_else(|| AppError(PdmError::Internal("org not found".into())))?;

    pdm_db::record_audit(
        &state.pool,
        user.org_id,
        Some(user.id),
        "",
        "user.login",
        "user",
        Some(user.id),
        None,
    )
    .await?;

    Ok(serde_json::json!({
        "token": token_value,
        "user": user,
        "org": org,
        "password_min_length": state.auth.password.rules.min_chars,
    })
    .into())
}

/// POST /auth/logout — delete the caller's token. Idempotent.
pub async fn logout(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    pdm_db::delete_token(&state.pool, authed.token_id).await?;
    Ok(serde_json::json!({ "ok": true }).into())
}

/// How long a device sign-in request waits for approval.
const DEVICE_LOGIN_MINUTES: i64 = 10;

/// Requests allowed to wait at once. This caps the public start route.
const DEVICE_LOGIN_MAX_PENDING: i64 = 500;

/// Letters and digits that do not look alike. The user compares the code, so the alphabet leaves out
/// 0, 1, O, I, U, A, E and Y.
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ23456789";

#[derive(Deserialize)]
pub struct DeviceStartReq {
    pub client: Option<String>,
}

#[derive(Deserialize)]
pub struct DeviceTokenReq {
    pub device_code: String,
}

fn sha256_text(s: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// The client's own description of itself. An unauthenticated caller sends it, and the portal
/// shows it. It is one line of printable text, at most 80 characters.
fn clean_client(raw: Option<&str>) -> String {
    raw.unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect::<String>()
        .trim()
        .to_string()
}

/// A user code in the form `XXXX-XXXX`, from [`USER_CODE_ALPHABET`].
fn new_user_code() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    let mut code = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            code.push('-');
        }
        code.push(char::from(
            USER_CODE_ALPHABET[rng.random_range(0..USER_CODE_ALPHABET.len())],
        ));
    }
    code
}

fn normal_user_code(code: &str) -> String {
    code.trim().to_ascii_uppercase()
}

/// POST /auth/device/start. Public. Starts a sign-in request. The client keeps `device_code` to
/// itself and shows `user_code`. The user approves the code in the portal at `/?device=<user_code>`.
/// The request expires in 10 minutes.
///
/// Every start counts on the address's own counter ([`crate::security::device_ip_key`]). The
/// address is refused while it waits after too many failures, as with failed sign-ins. The
/// global cap on waiting requests still applies.
pub async fn device_start(
    State(state): State<AppState>,
    Extension(ip): Extension<crate::security::ClientIp>,
    Json(body): Json<DeviceStartReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let ip_key = crate::security::device_ip_key(&ip);
    crate::security::check_ip_locked(&state, ip_key.as_deref()).await?;
    crate::security::note_ip_failure(&state, ip_key.as_deref()).await?;
    let client = clean_client(body.client.as_deref());
    let mut secret = [0u8; 32];
    {
        use rand::RngCore;
        rand::rng().fill_bytes(&mut secret);
    }
    let device_code = hex::encode(secret);
    for _ in 0..5 {
        let user_code = new_user_code();
        match pdm_db::start_device_login(
            &state.pool,
            &sha256_text(&device_code),
            &user_code,
            &client,
            DEVICE_LOGIN_MINUTES,
            DEVICE_LOGIN_MAX_PENDING,
        )
        .await
        {
            Ok(()) => {
                return Ok(Json(serde_json::json!({
                    "device_code": device_code,
                    "user_code": user_code,
                    "expires_in": DEVICE_LOGIN_MINUTES * 60,
                    "interval": 3,
                })));
            }
            Err(PdmError::Db(e))
                if e.as_database_error().and_then(|d| d.constraint())
                    == Some("device_logins_user_code_key") =>
            {
                continue;
            }
            Err(e) => return Err(AppError(e)),
        }
    }
    Err(AppError(PdmError::Internal(
        "could not pick a free sign-in code".into(),
    )))
}

/// POST /auth/device/token. Public. The client polls with its device code.
/// 409 `authorization_pending` while the user has not decided. 403 when the user refused. 404
/// `expired` when the request is unknown, expired or already collected. 200 with the token, once,
/// after approval.
pub async fn device_token(
    State(state): State<AppState>,
    Json(body): Json<DeviceTokenReq>,
) -> Result<Json<serde_json::Value>, AppError> {
    let token_value = format!("pdm_{}", Uuid::new_v4());
    match pdm_db::collect_device_login(
        &state.pool,
        &sha256_text(body.device_code.trim()),
        &sha256_text(&token_value),
        state.device_token_days,
    )
    .await?
    {
        pdm_db::DeviceCollect::Signed {
            org_id,
            user,
            token_id,
            expires_at,
        } => {
            pdm_db::record_audit(
                &state.pool,
                org_id,
                Some(user.id),
                "",
                "auth.device_sign_in",
                "token",
                Some(token_id),
                None,
            )
            .await?;
            Ok(Json(serde_json::json!({
                "token": token_value,
                "expires_at": expires_at,
                "user": { "id": user.id, "email": user.email, "display_name": user.display_name },
            })))
        }
        pdm_db::DeviceCollect::Pending => Err(AppError(PdmError::conflict_because(
            "authorization_pending",
            "Waiting for the code to be approved in the portal.",
        ))),
        pdm_db::DeviceCollect::Denied => Err(AppError(PdmError::Forbidden(
            "The sign-in was refused in the portal.".into(),
        ))),
        pdm_db::DeviceCollect::Gone => Err(AppError(PdmError::not_found_because(
            "expired",
            "This sign-in request expired or was already used. Start again.",
        ))),
    }
}

/// GET /auth/device/{user_code}. A request that waits for a decision, for the portal's prompt.
pub async fn device_show(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_code): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_user(&authed)?;
    let waiting = pdm_db::waiting_device_login(&state.pool, &normal_user_code(&user_code))
        .await?
        .ok_or_else(|| {
            AppError(PdmError::not_found_because(
                "expired",
                "No sign-in request waits with this code.",
            ))
        })?;
    Ok(Json(serde_json::json!(waiting)))
}

/// POST /auth/device/{user_code}/approve. Signs the desktop client in as the caller.
pub async fn device_approve(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_code): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    device_decide(&state, &authed, &user_code, true).await
}

/// POST /auth/device/{user_code}/deny. Refuses the desktop client's request.
pub async fn device_deny(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(user_code): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    device_decide(&state, &authed, &user_code, false).await
}

async fn device_decide(
    state: &AppState,
    authed: &Authed,
    user_code: &str,
    approve: bool,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(authed);
    let user = require_user(authed)?.clone();
    let code = normal_user_code(user_code);
    if !pdm_db::decide_device_login(&state.pool, &code, user.id, approve).await? {
        return Err(AppError(PdmError::not_found_because(
            "expired",
            "No sign-in request waits with this code.",
        )));
    }
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        if approve {
            "auth.device_approved"
        } else {
            "auth.device_denied"
        },
        "device_login",
        None,
        Some(serde_json::json!({ "user_code": code })),
    )
    .await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}
