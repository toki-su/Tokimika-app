# syntax=docker/dockerfile:1
# --- build ---------------------------------------------------------------------
FROM rust:1.83-slim AS build
WORKDIR /app
# Queries are checked against the committed .sqlx metadata; no database needed at build time.
ENV SQLX_OFFLINE=true
COPY Cargo.toml Cargo.lock ./
# Cache dependencies in their own layer.
RUN mkdir -p src/bin && echo 'fn main() {}' > src/main.rs && echo 'fn main() {}' > src/bin/seed.rs && touch src/lib.rs \
 && cargo build --release --locked --bins && rm -rf src target/release/.fingerprint/tomika*
COPY .sqlx .sqlx
COPY migrations migrations
COPY templates templates
COPY src src
RUN cargo build --release --locked --bins

# --- runtime -------------------------------------------------------------------
FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app
COPY --from=build /app/target/release/tomika-backend /app/tomika-backend
COPY --from=build /app/target/release/seed /app/seed
COPY --chown=nonroot:nonroot static /app/static
ENV BIND_ADDR=0.0.0.0:3000 STATIC_DIR=/app/static LOG_FORMAT=json
EXPOSE 3000
USER nonroot
# Migrations are embedded in the binary and run on start.
ENTRYPOINT ["/app/tomika-backend"]
