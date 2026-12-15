CREATE TABLE waitlist (
    id         BIGSERIAL PRIMARY KEY,
    email      TEXT NOT NULL UNIQUE CHECK (email = lower(email)),
    source     TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- waitlist(email) is indexed by its UNIQUE constraint.
