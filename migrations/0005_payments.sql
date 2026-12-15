-- Amounts in kopecks (BIGINT); never floats.
CREATE TABLE payments (
    id                UUID PRIMARY KEY,
    user_id           UUID NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    plan_id           TEXT REFERENCES plans (id),
    amount_kopecks    BIGINT NOT NULL CHECK (amount_kopecks >= 0),
    currency          TEXT NOT NULL DEFAULT 'rub',
    status            TEXT NOT NULL CHECK (status IN ('paid', 'failed', 'refunded', 'open')),
    stripe_invoice_id TEXT UNIQUE,
    paid_at           TIMESTAMPTZ,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX payments_user_id_idx ON payments (user_id);
CREATE INDEX payments_paid_at_idx ON payments (paid_at);
