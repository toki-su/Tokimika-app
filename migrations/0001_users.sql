-- Users. Roles are constrained in the database (OWNER > ADMIN > MEMBER).
CREATE TABLE users (
    id                 UUID PRIMARY KEY,
    email              TEXT NOT NULL UNIQUE CHECK (email = lower(email) AND position('@' in email) > 1),
    password_hash      TEXT NOT NULL,
    role               TEXT NOT NULL DEFAULT 'MEMBER' CHECK (role IN ('OWNER', 'ADMIN', 'MEMBER')),
    stripe_customer_id TEXT UNIQUE,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    blocked_at         TIMESTAMPTZ
);
-- users(email) is indexed by its UNIQUE constraint.
CREATE INDEX users_created_at_idx ON users (created_at);
