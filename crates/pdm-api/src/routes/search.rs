//! Search, audit and home routes.

use super::common::*;

#[derive(Deserialize)]
pub struct SearchQuery {
    /// Full text over part number, description and the full-text index. Empty (or omitted)
    /// runs the filters alone.
    #[serde(default)]
    pub q: String,
    pub project: Option<Uuid>,
    pub include_archived: Option<bool>,
    pub classification: Option<String>,
    pub state: Option<String>,
    pub kind: Option<String>,
    pub owner: Option<Uuid>,
    pub folder: Option<Uuid>,
    pub sheet_metal: Option<bool>,
    pub sort: Option<String>,
    pub dir: Option<String>,
    /// Only items with a property of this key; with `property_value`, the value must match
    /// it (a JSON literal when it parses, else text).
    pub property_key: Option<String>,
    pub property_value: Option<String>,
    /// ISO 8601 date or date-time bounds on the item's creation, inclusive.
    pub created_from: Option<String>,
    pub created_to: Option<String>,
    /// The same bounds on the head version's commit time (a summary's `modified_at`).
    pub modified_from: Option<String>,
    pub modified_to: Option<String>,
    /// The author of the head version (a summary's `modified_by`).
    pub modified_by: Option<Uuid>,
    /// Only items that a version of the named item references (its parts).
    pub used_in: Option<Uuid>,
    /// Only items that reference a version of the named item (its assemblies).
    pub uses: Option<Uuid>,
    pub page: Option<u32>,
    pub limit: Option<u32>,
}

/// A search date bound: an RFC 3339 date-time, or a plain date (midnight UTC).
/// A search date bound. A date-time is taken as it is; a plain date is the start of that day
/// (UTC) for a lower bound and its last microsecond for an upper bound (`end_of_day`), so
/// "created_to=2026-01-31" keeps the items of the 31st: the bounds are inclusive.
fn parse_search_time(
    what: &str,
    raw: &str,
    end_of_day: bool,
) -> Result<chrono::DateTime<chrono::Utc>, AppError> {
    let bad = || {
        AppError(PdmError::Validation(format!(
            "{what} must be an ISO 8601 date or date-time (2026-01-31 or 2026-01-31T12:00:00Z)"
        )))
    };
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Ok(d.with_timezone(&chrono::Utc));
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        let t = if end_of_day {
            d.and_hms_micro_opt(23, 59, 59, 999_999)
        } else {
            d.and_hms_opt(0, 0, 0)
        };
        if let Some(t) = t {
            return Ok(chrono::DateTime::from_naive_utc_and_offset(t, chrono::Utc));
        }
    }
    Err(bad())
}

/// GET /search?q=... — full text + server-side filters (classification, state, kind, owner,
/// folder, sheet metal, property value, created/modified date ranges, modified by, where-used)
/// + pagination.
pub async fn search(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let (page, limit) = pdm_db::pagination(q.page, q.limit);
    // A where-used filter names an item; refuse a name that is not this organization's so a
    // typo reads as 404 instead of an empty list.
    for (what, item) in [("used_in", q.used_in), ("uses", q.uses)] {
        if let Some(id) = item {
            if pdm_db::get_item_summary(&state.pool, id, org)
                .await?
                .is_none()
            {
                return Err(AppError(PdmError::NotFound(format!("{what} item {id}"))));
            }
        }
    }
    let parse_bound = |what: &str,
                       raw: Option<&str>|
     -> Result<Option<chrono::DateTime<chrono::Utc>>, AppError> {
        raw.map(|v| parse_search_time(what, v, what.ends_with("_to")))
            .transpose()
    };
    let filters = pdm_db::SearchFilters {
        prop_key: q.property_key,
        prop_value: q.property_value,
        created_from: parse_bound("created_from", q.created_from.as_deref())?,
        created_to: parse_bound("created_to", q.created_to.as_deref())?,
        modified_from: parse_bound("modified_from", q.modified_from.as_deref())?,
        modified_to: parse_bound("modified_to", q.modified_to.as_deref())?,
        modified_by: q.modified_by,
        used_in: q.used_in,
        uses: q.uses,
    };
    let p = pdm_db::search_items_paginated(
        &state.pool,
        org,
        q.project,
        &q.q,
        include_archived_flag(q.include_archived),
        q.classification.as_deref(),
        q.state.as_deref(),
        q.kind.as_deref(),
        q.owner,
        q.folder,
        q.sheet_metal,
        q.sort.as_deref(),
        q.dir.as_deref(),
        &filters,
        page,
        limit,
    )
    .await?;
    Ok(serde_json::json!({
        "results": p.items,
        "page": p.page,
        "limit": p.limit,
        "total": p.total,
        "has_more": p.has_more,
    })
    .into())
}

/// GET /audit?item=...&limit=...  (or ?since=<audit id>[&project=<project id>]: what a live page
/// or an outside system missed)
#[derive(Deserialize)]
pub struct AuditQuery {
    pub item: Option<Uuid>,
    pub limit: Option<u32>,
    pub since: Option<i64>,
    /// With `since` only: the rows of this project (the `project_id` in their detail).
    pub project: Option<Uuid>,
}

pub async fn audit(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    if let Some(since) = q.since {
        // Oldest first, background jobs included. `last_id` is read before the rows, so `next`
        // never moves past a row that this query could see. `next` is the cursor for the
        // next call: the last row when more rows wait, otherwise the newer of `last_id` and the
        // last row. A filtered poll that finds no rows still moves on.
        let limit = q.limit.unwrap_or(100).clamp(1, 200);
        let last_id = pdm_db::last_audit_id(&state.pool, org).await?;
        let events = pdm_db::list_audit_since(&state.pool, org, since, limit, q.project).await?;
        let has_more = events.len() >= limit as usize;
        let last_row = events.last().map(|ev| ev.id);
        let next = if has_more {
            last_row.unwrap_or(last_id)
        } else {
            last_row.map_or(last_id, |row| row.max(last_id))
        };
        return Ok(serde_json::json!({
            "events": events,
            "last_id": last_id,
            "has_more": has_more,
            "next": next,
        })
        .into());
    }
    let limit = q.limit.unwrap_or(50).min(200);
    let events = pdm_db::list_audit(&state.pool, org, q.item, limit).await?;
    Ok(serde_json::json!({ "events": events }).into())
}

/// GET /home — dashboard aggregate: KPIs + recent audit + my approvals +
/// active jobs in one round trip.
pub async fn home(
    State(state): State<AppState>,
    Extension(authed): Extension<Authed>,
) -> Result<Json<serde_json::Value>, AppError> {
    let org = require_org(&authed);
    let user = require_user(&authed)?.clone();
    let data = pdm_db::home_dashboard(&state.pool, org, user.id).await?;
    Ok(serde_json::json!(data).into())
}
