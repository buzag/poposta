# Rust toolchain for building PoPosta on the dev VM (cargo-leptos: SSR server + WASM client).
FROM rust:1-bookworm
RUN rustup target add wasm32-unknown-unknown \
 && curl -L --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/cargo-bins/cargo-binstall/main/install-from-binstall-release.sh | bash \
 && cargo binstall -y cargo-leptos \
 && rm -rf /usr/local/cargo/registry
ENV CARGO_TARGET_DIR=/work/target
WORKDIR /work
