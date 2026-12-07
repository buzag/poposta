#!/bin/sh
# Build and run PoPosta on the dev VM inside the builder container.
#   ./run.sh          debug build (fast to compile) and serve on :3000 (detached; docker logs -f poposta-app)
#   ./run.sh release  optimized build, for an instance people use: it is built
#                     while the running app keeps serving, then swapped in
#   ./run.sh seed     load dev inboxes, invites and sample mail
set -e
cd "$(dirname "$0")"
ENV_FILE="$PWD/poposta.env"
[ -f "$ENV_FILE" ] || { echo "missing $ENV_FILE (copy poposta.example.env)"; exit 1; }

CMD="${1:-serve}"
case "$CMD" in
  serve|seed) PROFILE=debug; FLAGS=""; LEPTOS_ENV=DEV ;;
  release) PROFILE=release; FLAGS="--release"; LEPTOS_ENV=PROD
    # Compile first, so the app is down only for the restart.
    ./cargo.sh cargo leptos build --release ;;
  *) echo "usage: ./run.sh [serve|release|seed]"; exit 1 ;;
esac

docker rm -f poposta-app >/dev/null 2>&1 || true
# Dex on the old dev VM is reached by its NetBird name, which containers can't resolve.
DEX_HOST=$(getent hosts poposta.netbird.local | awk '{print $1}')
if [ "$CMD" = "seed" ]; then MODE="--rm"; else MODE="-d --restart unless-stopped"; fi
exec docker run $MODE --name poposta-app --network host \
  ${DEX_HOST:+--add-host poposta.netbird.local:$DEX_HOST} \
  --env-file "$ENV_FILE" \
  -e LEPTOS_ENV="$LEPTOS_ENV" \
  -v "$HOME/poposta:/work" \
  -v poposta-cargo-registry:/usr/local/cargo/registry \
  -v poposta-cargo-git:/usr/local/cargo/git \
  -v poposta-target:/work/target \
  -v poposta-acme:/acme -e POPOSTA_ACME_DIR=/acme \
  -e CARGO_TERM_COLOR=never \
  -w /work poposta-builder sh -c '
    cargo leptos build $1
    if [ "$0" = "seed" ]; then exec target/$2/poposta-server seed; else exec target/$2/poposta-server; fi' "$CMD" "$FLAGS" "$PROFILE"
