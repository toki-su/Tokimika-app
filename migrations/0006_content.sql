CREATE TABLE content (
    id         UUID PRIMARY KEY,
    slug       TEXT NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    title      TEXT NOT NULL,
    body       TEXT NOT NULL DEFAULT '',
    published  BOOLEAN NOT NULL DEFAULT false,
    author_id  UUID REFERENCES users (id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
