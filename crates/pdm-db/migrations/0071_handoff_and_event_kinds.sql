-- Handoff requests and the event webhook kinds (issue #189).
-- A user asks the holder of a check-out to hand the item over: the holder sees the request in the
-- portal and by mail, and can check in, release the lock, or answer. The request is one row here,
-- and the same request goes out as a `checkout.handoff_requested` message to the organization's
-- webhook endpoints.
CREATE TABLE IF NOT EXISTS handoff_requests (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id       UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    item_id      UUID NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    requested_by UUID NOT NULL REFERENCES users(id),
    -- The lock holder the request was made for. The lease may end before the holder answers.
    holder_id    UUID NOT NULL REFERENCES users(id),
    message      TEXT NOT NULL DEFAULT '',
    status       TEXT NOT NULL DEFAULT 'open'
                 CHECK (status IN ('open', 'answered', 'cancelled')),
    answer       TEXT NOT NULL DEFAULT '',
    answered_by  UUID REFERENCES users(id),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    answered_at  TIMESTAMPTZ,
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- The item page lists the requests of one item, newest first.
CREATE INDEX IF NOT EXISTS handoff_requests_item_idx
    ON handoff_requests (item_id, created_at DESC);
-- The holder's own open requests.
CREATE INDEX IF NOT EXISTS handoff_requests_holder_idx
    ON handoff_requests (org_id, holder_id, status);

-- The chat preset of an endpoint: "" sends the signed JSON envelope as it is; "slack", "discord"
-- and "teams" send the chat service's own incoming-webhook message instead (the signature covers
-- those bytes).
ALTER TABLE release_message_endpoints
    ADD COLUMN IF NOT EXISTS preset TEXT NOT NULL DEFAULT ''
    CHECK (preset IN ('', 'slack', 'discord', 'teams'));

-- The worker reads the event rows that wait, oldest first. The release rows keep their own index
-- from migration 0067.
CREATE INDEX IF NOT EXISTS integration_outbox_events_pending_idx
    ON integration_outbox (created_at, id)
    WHERE status = 'pending'
      AND kind IN ('item.checked_in', 'checkout.handoff_requested', 'approval.requested');