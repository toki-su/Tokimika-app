-- Prices in kopecks. interval: 'free' | 'month' | 'year' | 'once' (lifetime).
CREATE TABLE plans (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    price_kopecks   BIGINT NOT NULL CHECK (price_kopecks >= 0),
    interval        TEXT NOT NULL CHECK (interval IN ('free', 'month', 'year', 'once')),
    stripe_price_id TEXT UNIQUE,
    features        JSONB NOT NULL DEFAULT '[]'::jsonb,
    sort_order      INT NOT NULL DEFAULT 0
);
