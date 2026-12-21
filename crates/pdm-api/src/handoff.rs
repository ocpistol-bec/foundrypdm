//! Handoff requests (issue #189): a user asks the holder of a checked-out item to hand it over.
//!
//! The request is one row in `handoff_requests`. The holder sees it in the portal (the item page
//! lists the open requests, and a live hint arrives with the audit row), and the server mails the
//! holder when mail is configured. The holder can check in, release the lock (both as usual), or
//! answer the request here. The requester can cancel their own open request.
//!
//! Every request also goes out as a `checkout.handoff_requested` message to the organization's
//! webhook endpoints (the outbox row is made here; the message worker sends it).
//!
//! The mail is best effort: a mail server that is not configured, or a send that fails, does not
//! refuse the request. The answer says whether the mail went (`emailed`).

use crate::auth::{Authed, require_user};
use crate::error::AppError;
use crate::routes::require_org;
use crate::state::AppState;
use axum::extract::{Extension, Path, State};
use axum::Json;
use pdm_core::PdmError;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// The longest handoff message or answer, in characters.
const MAX_TEXT_CHARS: usize = 2000;

#[derive(Deserialize)]
pub struct HandoffReq {
    /// Why the item is needed. Optional.
    pub message: Option<String>,
}

#[derive(Deserialize)]
pub struct HandoffAnswerReq {
    /// The holder's answer. Optional, but an empty answer is refused: a reply says something.
    pub answer: Option<String>,
}

/// A free text of a handoff request or answer: trimmed, at most [`MAX_TEXT_CHARS`] characters, no
/// control characters.
fn clean_text(raw: Option<&str>, what: &str) -> Result<String, AppError> {
    let text = raw.unwrap_or("").trim();
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(AppError(PdmError::Validation(format!(
            "the {what} is longer than {MAX_TEXT_CHARS} characters"
        ))));
    }
    if text.chars().any(char::is_control) {
        return Err(AppError(PdmError::Validation(format!(
            "the {what} has a control character"
        ))));
    }
    Ok(text.to_string())
}

/// One handoff request as the API answers it.
fn handoff_json(r: &pdm_db::HandoffRequest) -> Value {
    json!({
        "id": r.id,
        "item_id": r.item_id,
        "part_number": r.part_number,
        "requested_by": r.requested_by,
        "requested_by_name": r.requested_by_name,
        "holder_id": r.holder_id,
        "holder_name": r.holder_name,
        "message": r.message,
        "status": r.status,
        "answer": r.answer,
        "answered_by": r.answered_by,
        "created_at": r.created_at,
        "answered_at": r.answered_at,
    })
}

fn not_found() -> AppError {
    AppError(PdmError::NotFound("handoff request".into()))
}

/// POST /items/{item_id}/handoff — ask the holder to hand the item over. Any signed-in caller of
/// the organization; the item must be checked out by someone else, and no open request may exist
/// for it yet. Audited as `item.handoff_requested`, and queued as a `checkout.handoff_requested`
/// message. The holder is mailed when mail is configured.
pub async fn request_handoff(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
    Json(body): Json<HandoffReq>,
) -> Result<Json<Value>, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let message = clean_text(body.message.as_deref(), "handoff message")?;

    let lock = pdm_db::get_lock(&state.pool, item_id)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::conflict_because(
                "not_checked_out",
                "the item is not checked out, so there is nothing to hand over",
            ))
        })?;
    if lock.user_id == user.id {
        return Err(AppError(PdmError::conflict_because(
            "own_checkout",
            "you hold the check-out; check in or end the lock instead",
        )));
    }
    if let Some(open) = pdm_db::open_handoff_for_item(&state.pool, org, item_id).await? {
        return Err(AppError(PdmError::conflict_because(
            "handoff_open",
            format!(
                "{} already asked for this item; wait for an answer or cancel their request",
                open.requested_by_name
            ),
        )));
    }

    let request =
        pdm_db::create_handoff_request(&state.pool, org, item_id, user.id, lock.user_id, &message)
            .await?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.handoff_requested",
        "item",
        Some(item_id),
        Some(json!({
            "handoff_id": request.id,
            "holder": lock.user_id,
            "message": message,
        })),
    )
    .await?;
    pdm_db::enqueue_outbox(
        &state.pool,
        org,
        "checkout.handoff_requested",
        &json!({ "request_id": request.id, "item_id": item_id }),
    )
    .await?;

    let emailed = mail_holder(&state, org, &request, item_id).await;
    Ok(Json(json!({
        "request": handoff_json(&request),
        "emailed": emailed,
    })))
}

/// GET /items/{item_id}/handoffs — the item's handoff requests, open ones first and then the
/// newest settled ones, at most 20. Any signed-in caller of the organization.
pub async fn list_handoffs(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path(item_id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let org = require_org(&authed);
    let requests = pdm_db::list_item_handoffs(&state.pool, org, item_id, 20).await?;
    Ok(Json(json!({
        "requests": requests.iter().map(handoff_json).collect::<Vec<_>>(),
    })))
}

/// The request of the item in the path, or the 404.
async fn request_of_item(
    state: &AppState,
    org: Uuid,
    item_id: Uuid,
    request_id: Uuid,
) -> Result<pdm_db::HandoffRequest, AppError> {
    let request = pdm_db::get_handoff_request(&state.pool, org, request_id)
        .await?
        .ok_or_else(not_found)?;
    if request.item_id != item_id {
        return Err(not_found());
    }
    Ok(request)
}

/// POST /items/{item_id}/handoffs/{request_id}/reply — the holder answers the request. Only the
/// holder the request names, and only while it is open. Audited as `item.handoff_answered`.
pub async fn reply_handoff(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, request_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<HandoffAnswerReq>,
) -> Result<Json<Value>, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let answer = clean_text(body.answer.as_deref(), "answer")?;
    if answer.is_empty() {
        return Err(AppError(PdmError::BadRequest(
            "an answer must say something".into(),
        )));
    }
    let request = request_of_item(&state, org, item_id, request_id).await?;
    if request.holder_id != user.id {
        return Err(AppError(PdmError::Forbidden(
            "only the holder can answer this request".into(),
        )));
    }
    if request.status != "open" {
        return Err(AppError(PdmError::conflict_because(
            "handoff_not_open",
            format!("the request is already {}", request.status),
        )));
    }
    let answered = pdm_db::answer_handoff_request(&state.pool, org, request_id, user.id, &answer)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::conflict_because(
                "handoff_not_open",
                "the request was answered or cancelled meanwhile",
            ))
        })?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.handoff_answered",
        "item",
        Some(item_id),
        Some(json!({
            "handoff_id": answered.id,
            "requested_by": answered.requested_by,
        })),
    )
    .await?;
    Ok(Json(json!({ "request": handoff_json(&answered) })))
}

/// DELETE /items/{item_id}/handoffs/{request_id} — the requester cancels their own open request.
/// Audited as `item.handoff_cancelled`.
pub async fn cancel_handoff(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Path((item_id, request_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Value>, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let request = request_of_item(&state, org, item_id, request_id).await?;
    if request.requested_by != user.id {
        return Err(AppError(PdmError::Forbidden(
            "only the requester can cancel this request".into(),
        )));
    }
    if request.status != "open" {
        return Err(AppError(PdmError::conflict_because(
            "handoff_not_open",
            format!("the request is already {}", request.status),
        )));
    }
    let cancelled = pdm_db::cancel_handoff_request(&state.pool, org, request_id, user.id)
        .await?
        .ok_or_else(|| {
            AppError(PdmError::conflict_because(
                "handoff_not_open",
                "the request was answered or cancelled meanwhile",
            ))
        })?;
    pdm_db::record_audit(
        &state.pool,
        org,
        Some(user.id),
        "",
        "item.handoff_cancelled",
        "item",
        Some(item_id),
        Some(json!({ "handoff_id": cancelled.id })),
    )
    .await?;
    Ok(Json(json!({ "request": handoff_json(&cancelled) })))
}

/// Mails the holder about the request. Best effort: `false` when mail is not configured, the
/// holder has no mail to send to, or the send fails. The request stays made either way.
async fn mail_holder(state: &AppState, org: Uuid, request: &pdm_db::HandoffRequest, item_id: Uuid) -> bool {
    let raw = match pdm_db::get_mail_settings(&state.pool, org).await {
        Ok(raw) => raw,
        Err(_) => return false,
    };
    let mail = crate::mail::MailSettings::from_json(&raw);
    if !mail.configured() {
        return false;
    }
    let sendable =
        match crate::mail_oauth_routes::sendable(state, org, &mail).await {
            Ok(sendable) => sendable,
            Err(_) => return false,
        };
    let holder = match pdm_db::get_user_by_id(&state.pool, request.holder_id).await {
        Ok(Some(holder)) => holder,
        _ => return false,
    };
    let part = pdm_db::item_part_number(&state.pool, org, item_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| item_id.to_string());
    let subject = format!("Handoff requested: {part}");
    let text = handoff_mail_body(&request.requested_by_name, &part, &request.message);
    crate::mail::send_mail(&sendable, &holder.email, &subject, &text)
        .await
        .is_ok()
}

/// The plain-text mail that asks the holder for a handoff. Pure, so a test can pin the wording.
pub fn handoff_mail_body(requester: &str, part: &str, message: &str) -> String {
    let mut out = format!(
        "Hello,\n\n\
{requester} asked you for a handoff of {part} on Foundry PDM.\n\n\
You hold the check-out. Open the item in the portal to check it in, end the lock, or answer \
the request.\n"
    );
    if !message.is_empty() {
        out.push_str(&format!("\nTheir message:\n{message}\n"));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn clean_text_trims_and_caps() {
        assert_eq!(clean_text(None, "message").unwrap(), "");
        assert_eq!(clean_text(Some("  hi  "), "message").unwrap(), "hi");
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        let e = clean_text(Some(&long), "message").expect_err("too long");
        assert!(matches!(e, AppError(PdmError::Validation(_))));
        let control = clean_text(Some("a\nb"), "message");
        assert!(matches!(control, Err(AppError(PdmError::Validation(_)))));
    }

    #[test]
    fn the_mail_names_the_requester_and_the_part() {
        let body = handoff_mail_body("Ana", "BRK-01", "I need it today");
        assert!(body.contains("Ana asked you for a handoff of BRK-01"));
        assert!(body.contains("I need it today"));
        let without = handoff_mail_body("Ana", "BRK-01", "");
        assert!(!without.contains("Their message"));
    }
}