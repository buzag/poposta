#!/bin/sh
# Build and run PoPosta on the dev VM inside the builder container.
#   ./run.sh          build (cargo leptos) and serve on :3000 (detached; docker logs -f poposta-app)
#   ./run.sh seed     load dev inboxes, invites and sample mail
set -e
cd "$(dirname "$0")"
ENV_FILE="$PWD/poposta.env"
[ -f "$ENV_FILE" ] || { echo "missing $ENV_FILE (copy poposta.example.env)"; exit 1; }

docker rm -f poposta-app >/dev/null 2>&1 || true
if [ "${1:-serve}" = "seed" ]; then MODE="--rm"; else MODE="-d --restart unless-stopped"; fi
exec docker run $MODE --name poposta-app --network host \
  --add-host poposta.netbird.local:$(getent hosts poposta.netbird.local | awk '{print $1}') \
  --env-file "$ENV_FILE" \
  -v "$HOME/poposta:/work" \
  -v poposta-cargo-registry:/usr/local/cargo/registry \
  -v poposta-cargo-git:/usr/local/cargo/git \
  -v poposta-target:/work/target \
  -e CARGO_TERM_COLOR=never \
  -w /work poposta-builder sh -c '
    cargo leptos build
    if [ "$0" = "seed" ]; then exec target/debug/poposta-server seed; else exec target/debug/poposta-server; fi' "${1:-serve}"
