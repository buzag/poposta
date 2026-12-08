# PoPosta all-in-one image: the PoPosta server with a bundled Postgres and
# Stalwart, set up automatically on first start. See INSTALL.md.
#
#   docker build -t poposta .
#   docker run -d --name poposta -p 443:443 -p 25:25 -v poposta:/data \
#     -e POPOSTA_PUBLIC_URL=https://mail.example.com poposta

ARG STALWART_VERSION=v1.2.4

# --- Build: SSR server + WASM client with cargo-leptos ----------------------
# Debian 12 (glibc 2.36), so the binary in the release tarballs also runs on
# older distributions; the runtime below is Debian 13.
FROM rust:1-bookworm AS build
RUN rustup target add wasm32-unknown-unknown \
 && curl -L --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/cargo-bins/cargo-binstall/main/install-from-binstall-release.sh | bash \
 && cargo binstall -y cargo-leptos
# wasm-bindgen built here: the prebuilt one cargo-leptos downloads needs a
# newer glibc than Debian 12's. Same version as in Cargo.lock.
COPY Cargo.lock /tmp/Cargo.lock
RUN v=$(grep -A1 '^name = "wasm-bindgen"$' /tmp/Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p') \
 && test -n "$v" \
 && cargo install wasm-bindgen-cli --version "$v" --locked \
 && rm -rf /usr/local/cargo/registry /tmp/Cargo.lock
WORKDIR /src
COPY . .
# Shown by `poposta-server --version` and logged at start (the git commit).
ARG POPOSTA_BUILD=
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo leptos build --release \
 && mkdir -p /out \
 && cp target/release/poposta-server /out/ \
 && cp -r target/site /out/site

# The files of a release tarball: `docker build --target dist --output dist .`
FROM scratch AS dist
COPY --from=build /out /

FROM stalwartlabs/stalwart:${STALWART_VERSION} AS stalwart

# --- Runtime: official Postgres image + Stalwart + PoPosta -------------------
FROM postgres:18-trixie
LABEL org.opencontainers.image.title="PoPosta" \
      org.opencontainers.image.source="https://github.com/buzag/poposta" \
      org.opencontainers.image.licenses="FSL-1.1-ALv2"
# Changes with every build date (set by the release workflow), so a rebuild
# of the same version installs the Debian security updates of that day
# instead of reusing the cached layer.
ARG APT_REFRESH=unset
# Postgres 17 as well, only for pg_upgrade: the entrypoint converts the data
# of installs from PoPosta 0.4 and older (Postgres 17) on their first start.
# Debian updates since the base image was built go in too; gosu (replaced by
# run-as) and gnupg (unused here) only add findings to image scans.
RUN echo "packages as of $APT_REFRESH" \
 && sed -i 's/ main 18$/ main 18 17/' /etc/apt/sources.list.d/pgdg.list \
 && apt-get update \
 && apt-get upgrade -y \
 && apt-get install -y --no-install-recommends tini ca-certificates curl libcap2-bin postgresql-17 \
 && apt-get purge -y --auto-remove gnupg dirmngr gpg-agent gpgsm gpg gpgconf gnupg-l10n \
 && rm -rf /var/lib/apt/lists/* /usr/local/bin/gosu \
 && useradd --system --home-dir /data --shell /usr/sbin/nologin stalwart \
 && useradd --system --home-dir /data --shell /usr/sbin/nologin poposta
COPY --from=stalwart /usr/local/bin/stalwart /usr/local/bin/stalwart
# Stalwart runs unprivileged but listens on port 25.
RUN setcap cap_net_bind_service=+ep /usr/local/bin/stalwart
COPY --from=build /out/poposta-server /usr/local/lib/poposta/poposta-server
# PoPosta runs unprivileged but serves HTTPS on port 443.
RUN setcap cap_net_bind_service=+ep /usr/local/lib/poposta/poposta-server
# `poposta-server` on the PATH reads the settings from /data, so
# `docker exec poposta poposta-server …` works.
COPY deploy/docker/poposta-server.sh /usr/local/bin/poposta-server
COPY --from=build /out/site /opt/poposta/site
COPY deploy/docker/entrypoint.sh /usr/local/bin/poposta-entrypoint
COPY deploy/docker/run-as.sh /usr/local/bin/run-as
RUN chmod 755 /usr/local/bin/poposta-entrypoint /usr/local/bin/poposta-server /usr/local/bin/run-as

ENV LEPTOS_SITE_ROOT=/opt/poposta/site \
    LEPTOS_SITE_PKG_DIR=pkg \
    LEPTOS_SITE_ADDR=0.0.0.0:3000 \
    LEPTOS_OUTPUT_NAME=poposta \
    LEPTOS_ENV=PROD \
    RUST_LOG=info,sqlx=warn,tower_http=warn
VOLUME /data
EXPOSE 443 3000 25
HEALTHCHECK --interval=30s --timeout=5s --start-period=120s \
  CMD curl -fsS http://127.0.0.1:3000/healthz || exit 1
STOPSIGNAL SIGTERM
ENTRYPOINT ["tini", "--", "poposta-entrypoint"]
