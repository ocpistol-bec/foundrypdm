//! End-to-end check of the handoff requests and the event webhook kinds (issue #189).
//!
//! The tests check:
//! 1. The handoff course: a request reaches the holder's item page, the refusals (own checkout,
//!    no checkout, a second open request, a stranger answering), the holder's answer, the
//!    requester's cancel, and the audit rows. The lock stays with the holder throughout.
//! 2. The webhook events: a check-in, a handoff request and an approval needed each reach an
//!    endpoint that selects their kind, signed, with the item and the people they name.
//! 3. The chat presets: a Slack, Discord and Teams endpoint gets the chat service's own message
//!    instead of the signed JSON, and the signature covers those bytes. A test message follows
//!    the preset too.
//!
//! Requires:
//!   PDM_E2E=1
//!   PDM_E2E_BASE            (default http://127.0.0.1:8080)
//!   PDM_E2E_ADMIN_TOKEN
//!   PDM_E2E_HOOK_BIND       (where the test receiver listens; default 127.0.0.1:0, a free port)
//!   PDM_E2E_HOOK_HOST       (the host name the server uses for the receiver; default 127.0.0.1)
//!
//! Run it one test at a time (`--test-threads 1`) against a disposable server. Its settings are
//! `PDM_RELEASE_MESSAGES_ALLOW_HTTP=1`, `PDM_RELEASE_MESSAGES_POLL_SECS=1` and
//! `PDM_RELEASE_MESSAGES_RETRY_SECS=1`. The tests create users, projects and items.

mod common;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::http::StatusCode as HookStatus;
use axum::routing::post;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{admin_token, client, enabled, item_with_version, send, upload};
use hmac::{Hmac, Mac};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

// ── The test receiver ──────────────────────────────────────────────────────

#[derive(Clone)]
struct Hook {
    base_url: String,
    got: Arc<Mutex<Vec<Got>>>,
}

#[derive(Clone, Debug)]
struct Got {
    name: String,
    /// The header names in lower case.
    headers: HashMap<String, String>,
    body: String,
}

impl Got {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map(String::as_str).unwrap_or("")
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("the body is JSON")
    }
}

impl Hook {
    /// Every message the receiver got on `name`, in arrival order.
    fn all_on(&self, name: &str) -> Vec<Got> {
        self.got
            .lock()
            .expect("the receiver lock")
            .iter()
            .filter(|g| g.name == name)
            .cloned()
            .collect()
    }

    /// Wait until at least `count` messages on `name` match `pred`, else panic with what arrived.
    async fn wait_for(
        &self,
        name: &str,
        pred: impl Fn(&Got) -> bool,
        count: usize,
        secs: u64,
    ) -> Vec<Got> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let found: Vec<Got> = self
                .got
                .lock()
                .expect("the receiver lock")
                .iter()
                .filter(|g| g.name == name && pred(g))
                .cloned()
                .collect();
            if found.len() >= count {
                return found;
            }
            if Instant::now() >= deadline {
                let arrived: Vec<String> = self
                    .all_on(name)
                    .iter()
                    .map(|g| format!("{}: {}", g.header("x-foundrypdm-kind"), g.body))
                    .collect();
                panic!(
                    "fewer than {count} matching messages on {name} after {secs} s; arrived: {arrived:?}"
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

async fn receive(
    State(hook): State<Hook>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: String,
) -> HookStatus {
    let headers: HashMap<String, String> = headers
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    hook.got
        .lock()
        .expect("the receiver lock")
        .push(Got {
            name: name.clone(),
            headers,
            body,
        });
    HookStatus::OK
}

async fn start_hook() -> Hook {
    let bind = std::env::var("PDM_E2E_HOOK_BIND").unwrap_or_else(|_| "127.0.0.1:0".into());
    let host = std::env::var("PDM_E2E_HOOK_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .unwrap_or_else(|e| panic!("bind the test receiver on {bind}: {e}"));
    let port = listener.local_addr().expect("the bound address").port();
    let hook = Hook {
        base_url: format!("http://{host}:{port}"),
        got: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/hook/{name}", post(receive))
        .with_state(hook.clone());
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("the test receiver runs")
    });
    hook
}

// ── Signatures ─────────────────────────────────────────────────────────────

/// The Standard Webhooks signature for an id, a timestamp and a body.
fn expected_signature(secret: &str, id: &str, ts: &str, body: &str) -> String {
    let raw = secret.strip_prefix("whsec_").expect("a whsec_ secret");
    let key = STANDARD.decode(raw).expect("the secret is base64");
    let mut mac = <Hmac<Sha256>>::new_from_slice(&key).expect("an HMAC key");
    mac.update(format!("{id}.{ts}.{body}").as_bytes());
    format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()))
}

/// Check one received message on its own: the signature over its stored bytes, the time and the
/// headers.
fn check_signature(secret: &str, got: &Got) {
    let id = got.header("webhook-id");
    let ts = got.header("webhook-timestamp");
    let sig = got.header("webhook-signature");
    let expected = expected_signature(secret, id, ts, &got.body);
    assert!(
        sig.split(' ').any(|s| s == expected),
        "the signature {sig} does not match {expected}"
    );
    let sent: i64 = ts.parse().expect("the timestamp is Unix seconds");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs() as i64;
    assert!((now - sent).abs() <= 300, "the timestamp is {sent}, now is {now}");
    assert_eq!(got.header("idempotency-key"), id, "the idempotency key");
}

fn kind_of(g: &Got) -> &str {
    g.header("x-foundrypdm-kind")
}

// ── Helpers ────────────────────────────────────────────────────────────────

async fn project(c: &Client, token: &str, key: &str) -> String {
    let (s, v) = send(
        &c,
        Method::POST,
        "/projects",
        token,
        Some(json!({ "name": format!("handoff-{key}") })),
    )
    .await;
    assert!(s.is_success(), "create project: {s} {v}");
    v["project"]["id"].as_str().expect("project id").to_string()
}

/// A new staff user with a display name: (user id, token).
async fn user_named(c: &Client, key: &str, role: &str, name: &str) -> (String, String) {
    let slug = name.to_ascii_lowercase().replace(' ', "-");
    let (s, v) = send(
        &c,
        Method::POST,
        "/users",
        &admin_token(),
        Some(json!({
            "email": format!("{role}-{key}-{slug}@test.invalid"),
            "display_name": name,
            "role": role,
        })),
    )
    .await;
    assert!(s.is_success(), "create {name}: {s} {v}");
    let id = v["user"]["id"].as_str().expect("user id").to_string();
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/users/{id}/tokens"),
        &admin_token(),
        Some(json!({ "name": "e2e-handoff" })),
    )
    .await;
    assert!(s.is_success(), "token for {name}: {s} {v}");
    (id, v["token"].as_str().expect("token").to_string())
}

async fn checkout(c: &Client, token: &str, item: &str, workstation: &str) -> StatusCode {
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/checkout"),
        token,
        Some(json!({ "workstation": workstation })),
    )
    .await;
    assert!(s.is_success(), "checkout: {s} {v}");
    s
}

/// The open handoff request of an item, from `GET /items/{item}/handoffs`.
async fn open_request(c: &Client, token: &str, item: &str) -> Value {
    let (s, v) = send(
        &c,
        Method::GET,
        &format!("/items/{item}/handoffs"),
        token,
        None,
    )
    .await;
    assert!(s.is_success(), "list handoffs: {s} {v}");
    v["requests"]
        .as_array()
        .and_then(|rs| rs.iter().find(|r| r["status"] == "open").cloned())
        .unwrap_or(Value::Null)
}

async fn audit_actions(c: &Client, token: &str, item: &str) -> Vec<String> {
    let (s, v) = send(
        &c,
        Method::GET,
        &format!("/audit?item={item}"),
        token,
        None,
    )
    .await;
    assert!(s.is_success(), "GET /audit: {s} {v}");
    v["events"]
        .as_array()
        .map(|evs| {
            evs.iter()
                .filter_map(|e| e["action"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A new endpoint for the receiver's `name`: (endpoint id, secret).
async fn add_endpoint(c: &Client, hook: &Hook, name: &str, kinds: &[&str], preset: &str) -> (String, String) {
    let mut body = json!({
        "url": format!("{}/hook/{name}", hook.base_url),
        "kinds": kinds,
    });
    if !preset.is_empty() {
        body["preset"] = json!(preset);
    }
    let (s, v) = send(
        &c,
        Method::POST,
        "/release-messages/endpoints",
        &admin_token(),
        Some(body),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "create endpoint {name}: {s} {v}");
    let secret = v["secret"].as_str().expect("the secret").to_string();
    assert_eq!(v["endpoint"]["preset"], json!(preset), "the preset: {v}");
    (
        v["endpoint"]["id"].as_str().expect("endpoint id").to_string(),
        secret,
    )
}

// ── 1. The handoff course ──────────────────────────────────────────────────

#[tokio::test]
#[ignore]
async fn handoff_request_reaches_the_holder_and_runs_its_course() {
    if !enabled() {
        eprintln!("PDM_E2E not set; skipping");
        return;
    }
    let c = client();
    let key = Uuid::new_v4().to_string();
    let pid = project(&c, &admin_token(), &key).await;
    let (ana_id, ana) = user_named(&c, &key, "editor", "Ana Handoff").await;
    let (ben_id, ben) = user_named(&c, &key, "editor", "Ben Handoff").await;
    let (item, _version) = item_with_version(&c, &ana, &pid, "handoff course").await;

    // Ana holds the check-out. Ben asks for a handoff.
    checkout(&c, &ana, &item, "ws-a").await;
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoff"),
        &ben,
        Some(json!({ "message": "I need it for the demo" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "request handoff: {s} {v}");
    let request = &v["request"];
    assert_eq!(request["status"], json!("open"));
    assert_eq!(request["requested_by"], json!(ben_id));
    assert_eq!(request["holder_id"], json!(ana_id));
    assert_eq!(request["holder_name"], json!("Ana Handoff"));
    assert_eq!(request["message"], json!("I need it for the demo"));
    assert_eq!(v["emailed"], json!(false), "mail is not configured here");
    let rid = request["id"].as_str().expect("request id").to_string();

    // The request shows on the item page, to the holder and to anyone else.
    let open = open_request(&c, &ana, &item).await;
    assert_eq!(open["id"], request["id"], "the holder sees the open request");

    // The refusals: a second open request, the holder asking, and an item nobody holds.
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoff"),
        &ben,
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "a second open request");
    assert_eq!(v["error"]["reason"], json!("handoff_open"));
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoff"),
        &ana,
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "the holder asking");
    assert_eq!(v["error"]["reason"], json!("own_checkout"));
    let (free, _) = item_with_version(&c, &ana, &pid, "nobody holds it").await;
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{free}/handoff"),
        &ben,
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "an item nobody holds");
    assert_eq!(v["error"]["reason"], json!("not_checked_out"));

    // A stranger may not answer; the holder may.
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoffs/{rid}/reply"),
        &admin_token(),
        Some(json!({ "answer": "not mine" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "a stranger answers");
    assert!(v["error"]["message"].as_str().unwrap_or("").contains("holder"));

    let (s, _) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoffs/{rid}/reply"),
        &ben,
        Some(json!({ "answer": "" })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an empty answer");

    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoffs/{rid}/reply"),
        &ana,
        Some(json!({ "answer": "I'll check it in within the hour" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "the holder answers: {s} {v}");
    assert_eq!(v["request"]["status"], json!("answered"));
    assert_eq!(v["request"]["answer"], json!("I'll check it in within the hour"));

    // Answering twice is a conflict.
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoffs/{rid}/reply"),
        &ana,
        Some(json!({ "answer": "again" })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "answering twice");
    assert_eq!(v["error"]["reason"], json!("handoff_not_open"));

    // The lock is still Ana's: a handoff request never moves it.
    let (s, v) = send(&c, Method::GET, &format!("/items/{item}"), &ben, None).await;
    assert!(s.is_success());
    assert_eq!(v["lock"]["user_id"], json!(ana_id), "the handoff left the lock alone");

    // A new request: only its requester cancels it, and the cancel is audited.
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoff"),
        &ben,
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "a new request: {s} {v}");
    let rid2 = v["request"]["id"].as_str().expect("request id").to_string();
    let (s, _) = send(
        &c,
        Method::DELETE,
        &format!("/items/{item}/handoffs/{rid2}"),
        &ana,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "a stranger cancels");
    let (s, v) = send(
        &c,
        Method::DELETE,
        &format!("/items/{item}/handoffs/{rid2}"),
        &ben,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "the requester cancels: {s} {v}");
    assert_eq!(v["request"]["status"], json!("cancelled"));

    // The audit trail carries the three handoff actions.
    let actions = audit_actions(&c, &admin_token(), &item).await;
    for want in [
        "item.handoff_requested",
        "item.handoff_answered",
        "item.handoff_cancelled",
    ] {
        assert!(actions.iter().any(|a| a == want), "the audit holds {want}: {actions:?}");
    }
}

// ── 2. The webhook events ──────────────────────────────────────────────────

#[tokio::test]
#[ignore]
async fn webhook_events_reach_the_endpoint() {
    if !enabled() {
        eprintln!("PDM_E2E not set; skipping");
        return;
    }
    let c = client();
    let hook = start_hook().await;
    let key = Uuid::new_v4().to_string();
    let pid = project(&c, &admin_token(), &key).await;
    let (ana_id, ana) = user_named(&c, &key, "editor", "Ana Events").await;
    let (ben_id, ben) = user_named(&c, &key, "editor", "Ben Events").await;
    let (item, _version) = item_with_version(&c, &ana, &pid, "event kinds").await;
    let (_ep, secret) = add_endpoint(
        &c,
        &hook,
        "events",
        &["item.checked_in", "checkout.handoff_requested", "approval.requested"],
        "",
    )
    .await;

    // Ana checks out and Ben asks for a handoff.
    checkout(&c, &ana, &item, "ws-a").await;
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoff"),
        &ben,
        Some(json!({ "message": "the demo waits on it" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "request handoff: {s} {v}");
    let request_id = v["request"]["id"].as_str().expect("request id").to_string();

    let got = hook
        .wait_for("events", |g| kind_of(g) == "checkout.handoff_requested", 1, 30)
        .await;
    let g = &got[0];
    check_signature(&secret, g);
    let d = &g.json()["data"];
    assert_eq!(d["request_id"], json!(request_id));
    assert_eq!(d["item_id"], json!(item));
    assert_eq!(d["requested_by"], json!(ben_id));
    assert_eq!(d["requested_by_name"], json!("Ben Events"));
    assert_eq!(d["holder_id"], json!(ana_id));
    assert_eq!(d["holder_name"], json!("Ana Events"));
    assert_eq!(d["message"], json!("the demo waits on it"));
    assert!(d["part_number"].as_str().is_some_and(|p| !p.is_empty()), "the part number: {d}");
    // The signed envelope holds the four fields.
    let body = g.json();
    assert_eq!(body.as_object().expect("an object").len(), 4, "the envelope: {body}");

    // Ana checks the item in: the check-in goes out too.
    let (s, blob) = upload(&c, &ana, format!("handoff event {item}").into_bytes()).await;
    assert!(s.is_success(), "upload: {s} {blob}");
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/checkin"),
        &ana,
        Some(json!({
            "sha256": blob["blob"]["sha256"],
            "filename": format!("part-{item}.step"),
            "commit_message": "the handoff version",
            "base_version": 1,
            "workstation": "ws-a",
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "checkin: {s} {v}");
    let seq = v["version"]["seq"].as_i64().expect("version seq");

    let got = hook
        .wait_for("events", |g| kind_of(g) == "item.checked_in", 1, 30)
        .await;
    let g = &got[0];
    check_signature(&secret, g);
    let d = &g.json()["data"];
    assert_eq!(d["item_id"], json!(item));
    assert_eq!(d["seq"], json!(seq));
    assert_eq!(d["user_id"], json!(ana_id));
    assert_eq!(d["user_name"], json!("Ana Events"));
    assert_eq!(d["commit_message"], json!("the handoff version"));
    assert!(d["version_id"].as_str().is_some(), "the version id: {d}");

    // An approval needed goes out as well.
    let (s, v) = send(
        &c,
        Method::POST,
        "/approvals",
        &ana,
        Some(json!({ "item_id": item, "assignee_ids": [ben_id], "note": "please review" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "create approval: {s} {v}");
    let request_id = v["approval_request"]["id"].as_str().expect("approval id").to_string();

    let got = hook
        .wait_for("events", |g| kind_of(g) == "approval.requested", 1, 30)
        .await;
    let g = &got[0];
    check_signature(&secret, g);
    let d = &g.json()["data"];
    assert_eq!(d["request_id"], json!(request_id));
    assert_eq!(d["item_id"], json!(item));
    assert_eq!(d["requested_by"], json!(ana_id));
    assert_eq!(d["assignees"], json!([ben_id]));
    assert!(d["part_number"].as_str().is_some_and(|p| !p.is_empty()), "the part number: {d}");
}

// ── 3. The chat presets ────────────────────────────────────────────────────

#[tokio::test]
#[ignore]
async fn chat_preset_endpoints_get_their_own_message() {
    if !enabled() {
        eprintln!("PDM_E2E not set; skipping");
        return;
    }
    let c = client();
    let hook = start_hook().await;
    let key = Uuid::new_v4().to_string();
    let pid = project(&c, &admin_token(), &key).await;
    let (_, ana) = user_named(&c, &key, "editor", "Ana Chat").await;
    let (_, ben) = user_named(&c, &key, "editor", "Ben Chat").await;
    let (item, _version) = item_with_version(&c, &ana, &pid, "chat presets").await;
    let (slack_ep, slack_secret) = add_endpoint(&c, &hook, "chat-slack", &["checkout.handoff_requested"], "slack").await;
    let (_, discord_secret) = add_endpoint(&c, &hook, "chat-discord", &["checkout.handoff_requested"], "discord").await;
    let (_, teams_secret) = add_endpoint(&c, &hook, "chat-teams", &["checkout.handoff_requested"], "teams").await;

    checkout(&c, &ana, &item, "ws-a").await;
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/items/{item}/handoff"),
        &ben,
        Some(json!({ "message": "bring it to standup" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "request handoff: {s} {v}");

    // Each chat endpoint gets its own format, signed over those bytes.
    let got = hook
        .wait_for("chat-slack", |g| kind_of(g) == "checkout.handoff_requested", 1, 30)
        .await;
    let g = &got[0];
    check_signature(&slack_secret, g);
    let body = g.json();
    assert_eq!(body.as_object().expect("an object").len(), 1, "Slack takes one field: {body}");
    let text = body["text"].as_str().expect("the text").to_string();
    assert!(text.contains("Handoff requested"), "the text: {text}");
    assert!(text.contains("Ben Chat"), "the text names the requester: {text}");
    assert!(text.contains("bring it to standup"), "the text holds the message: {text}");

    let got = hook
        .wait_for("chat-discord", |g| kind_of(g) == "checkout.handoff_requested", 1, 30)
        .await;
    let g = &got[0];
    check_signature(&discord_secret, g);
    let body = g.json();
    assert!(body["content"].as_str().is_some(), "Discord takes content: {body}");
    assert!(body.get("text").is_none(), "no text field for Discord: {body}");

    let got = hook
        .wait_for("chat-teams", |g| kind_of(g) == "checkout.handoff_requested", 1, 30)
        .await;
    let g = &got[0];
    check_signature(&teams_secret, g);
    let body = g.json();
    assert!(body["text"].as_str().is_some(), "Teams takes text: {body}");

    // The test message follows the preset too.
    let (s, v) = send(
        &c,
        Method::POST,
        &format!("/release-messages/endpoints/{slack_ep}/test"),
        &admin_token(),
        None,
    )
    .await;
    assert!(s.is_success(), "test message: {s} {v}");
    let got = hook
        .wait_for("chat-slack", |g| g.header("x-foundrypdm-kind") == "endpoint.test", 1, 30)
        .await;
    let g = &got[0];
    let text = g.json()["text"].as_str().expect("the test text").to_string();
    assert!(text.contains("Test message"), "the test text: {text}");
}