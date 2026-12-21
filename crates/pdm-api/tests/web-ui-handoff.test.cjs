// Handoff requests on the item page and the live toast for the holder (issue #189):
// the banner shows the open request to the holder, the requester and anyone else; the dialogs
// call the handoff routes; the toast goes to the holder only.
// Run with: node --test crates/pdm-api/tests/web-ui-handoff.test.cjs
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const app = fs.readFileSync(path.join(__dirname, "../static/app.js"), "utf8").replace(/\r\n/g, "\n");

// Loads the named functions of app.js into a fresh vm context with the given globals.
function loadFunctions(names, globals){
  const context = vm.createContext(globals || {});
  for (const name of names){
    const start = app.indexOf("function " + name + "(");
    assert(start >= 0, "missing function " + name);
    const asyncStart = app.slice(start - 6, start) === "async " ? start - 6 : start;
    const rest = app.slice(start);
    const end = rest.search(/\n(?:async )?function |\n\/\/ ──/);
    vm.runInContext(app.slice(asyncStart, end < 0 ? app.length : start + end), context);
  }
  return context;
}

const OPEN = { id: "h1", item_id: "i1", part_number: "BE-000010", status: "open",
  requested_by: "u2", requested_by_name: "Ben", holder_id: "u1", holder_name: "Ana",
  message: "I need it today", answer: "", created_at: "2026-12-21T10:00:00Z" };
const ANSWERED = Object.assign({}, OPEN, { status: "answered", answer: "sure" });

// ── the banner ─────────────────────────────────────────────────────────────
const bannerCtx = () => loadFunctions(["handoffBannerHtml", "openHandoff"], { myId: () => "u1", esc: s => String(s) });

test("no open request gives no banner", () => {
  assert.equal(bannerCtx().handoffBannerHtml([]), "");
  assert.equal(bannerCtx().handoffBannerHtml([ANSWERED]), "");
});

test("the holder gets the Answer button", () => {
  const out = bannerCtx().handoffBannerHtml([OPEN]);
  assert.match(out, /Ben asked for a handoff of this item/);
  assert.match(out, /I need it today/);
  assert.match(out, /id='dhandoff-reply'/);
  assert.doesNotMatch(out, /dhandoff-cancel/);
});

test("the requester gets the Cancel button", () => {
  const ctx = loadFunctions(["handoffBannerHtml", "openHandoff"], { myId: () => "u2", esc: s => String(s) });
  const out = ctx.handoffBannerHtml([OPEN]);
  assert.match(out, /id='dhandoff-cancel'/);
  assert.doesNotMatch(out, /dhandoff-reply/);
});

test("anyone else sees the ask, with no buttons", () => {
  const ctx = loadFunctions(["handoffBannerHtml", "openHandoff"], { myId: () => "u3", esc: s => String(s) });
  const out = ctx.handoffBannerHtml([OPEN]);
  assert.match(out, /Ben asked for a handoff of this item/);
  assert.doesNotMatch(out, /<button/);
});

// ── the dialogs ────────────────────────────────────────────────────────────
// A context that records the API calls and the toasts, and answers the dialog with `fields`.
function dialogCtx(fields, me){
  const calls = [], toasts = [];
  let reloads = 0;
  const ctx = loadFunctions(
    ["doHandoffRequest", "doHandoffReply", "doHandoffCancel"],
    {
      api: async (method, url, body) => { calls.push(method + " " + url + " " + JSON.stringify(body || null)); return { request: OPEN, emailed: false }; },
      toast: (msg, kind) => toasts.push([msg, kind]),
      openModal: async (title, fields2, opt) => {
        toasts.push(["dialog:" + title, ""]);
        return opt && opt.onSubmit ? opt.onSubmit(fields) : true;
      },
      CUR_RELOAD: () => { reloads++; },
      esc: s => String(s),
    }
  );
  return { ctx, calls, toasts, reloads: () => reloads };
}

test("the request dialog posts the message and reloads", async () => {
  const { ctx, calls, toasts, reloads } = dialogCtx({ msg: "the demo waits" });
  await ctx.doHandoffRequest({ id: "i1", part_number: "BE-000010" });
  assert.deepEqual(calls, ["POST /items/i1/handoff {\"message\":\"the demo waits\"}"]);
  assert.equal(toasts.at(-1)[1], "ok");
  assert.match(toasts.at(-1)[0], /notified in the portal\.$/, "no mail claim when the mail did not go");
  assert.equal(reloads(), 1);
});

test("the request dialog says so when the holder was mailed", async () => {
  const calls = [], toasts = [];
  const ctx = loadFunctions(["doHandoffRequest"], {
    api: async () => ({ request: OPEN, emailed: true }),
    toast: (msg, kind) => toasts.push([msg, kind]),
    openModal: async (title, fields, opt) => opt.onSubmit({ msg: "" }),
    CUR_RELOAD: () => {}, esc: s => String(s),
  });
  await ctx.doHandoffRequest({ id: "i1" });
  assert.deepEqual(calls, []);
  assert.match(toasts.at(-1)[0], /and by mail/);
});

test("the request dialog does nothing when it is cancelled", async () => {
  const calls = [];
  const ctx = loadFunctions(["doHandoffRequest"], {
    api: async (m, u) => { calls.push(m + " " + u); return {}; },
    toast: () => {},
    openModal: async () => null,
    CUR_RELOAD: () => {}, esc: s => String(s),
  });
  await ctx.doHandoffRequest({ id: "i1" });
  assert.deepEqual(calls, []);
});

test("the reply dialog posts the answer and reloads", async () => {
  const { ctx, calls, reloads } = dialogCtx({ answer: "I'll check it in within the hour" });
  await ctx.doHandoffReply(OPEN);
  assert.deepEqual(calls, ["POST /items/i1/handoffs/h1/reply {\"answer\":\"I'll check it in within the hour\"}"]);
  assert.equal(reloads(), 1);
});

test("the cancel dialog deletes the request and reloads", async () => {
  const { ctx, calls, reloads } = dialogCtx({});
  await ctx.doHandoffCancel(OPEN);
  assert.deepEqual(calls, ["DELETE /items/i1/handoffs/h1 null"]);
  assert.equal(reloads(), 1);
});

// ── the live toast ─────────────────────────────────────────────────────────
test("the live toast goes to the holder only", async () => {
  const toasts = [];
  const requests = [OPEN];
  const ctx = loadFunctions(["notifyHandoff", "handoffsOf", "openHandoff"], {
    myId: () => "u1",
    api: async () => ({ requests }),
    toast: (msg, kind, opts) => toasts.push([msg, kind, opts]),
    openDetail: () => {},
  });
  await ctx.notifyHandoff("i1");
  assert.equal(toasts.length, 1, "the holder is told");
  assert.match(toasts[0][0], /Ben asked you for a handoff of BE-000010/);
  assert.equal(toasts[0][2].action.label, "Open");

  // Someone else holding nothing hears nothing.
  const other = loadFunctions(["notifyHandoff", "handoffsOf", "openHandoff"], {
    myId: () => "u3",
    api: async () => ({ requests }),
    toast: (msg, kind) => toasts.push([msg, kind]),
    openDetail: () => {},
  });
  const before = toasts.length;
  await other.notifyHandoff("i1");
  assert.equal(toasts.length, before, "a stranger is not told");

  // A request that is answered no longer toasts.
  const settled = loadFunctions(["notifyHandoff", "handoffsOf", "openHandoff"], {
    myId: () => "u1",
    api: async () => ({ requests: [ANSWERED] }),
    toast: () => toasts.push(["x"]),
    openDetail: () => {},
  });
  const n = toasts.length;
  await settled.notifyHandoff("i1");
  assert.equal(toasts.length, n, "an answered request is quiet");
});