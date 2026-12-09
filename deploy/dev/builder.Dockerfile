# Rust toolchain for building PoPosta on the dev VM (cargo-leptos: SSR server + WASM client).
FROM rust:1-bookworm
# PostgreSQL 18 client tools (pg_dumpall) for Admin → Backup: the live app
# runs in this image, and pg_dumpall must not be older than the database.
RUN install -d /usr/share/postgresql-common/pgdg \
 && curl -fsSL -o /usr/share/postgresql-common/pgdg/apt.postgresql.org.asc https://www.postgresql.org/media/keys/ACCC4CF8.asc \
 && echo "deb [signed-by=/usr/share/postgresql-common/pgdg/apt.postgresql.org.asc] https://apt.postgresql.org/pub/repos/apt bookworm-pgdg main" > /etc/apt/sources.list.d/pgdg.list \
 && apt-get update \
 && apt-get install -y --no-install-recommends postgresql-client-18 \
 && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown \
 && cargo install cargo-leptos --version 0.3.13 --locked \
 && rm -rf /usr/local/cargo/registry
ENV CARGO_TARGET_DIR=/work/target
WORKDIR /work
