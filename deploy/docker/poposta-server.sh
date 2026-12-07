#!/bin/bash
# poposta-server with the container's settings, also for `docker exec`:
# values from the environment win; /data/secrets.env and
# /data/stalwart-admin.env fill in the rest (readable only by root, so the
# app itself gets them from the entrypoint).
load() {
  [[ -r $1 ]] || return 0
  local k v
  while IFS='=' read -r k v; do
    [[ -z $k || $k == \#* ]] && continue
    if [[ -z ${!k:-} ]]; then export "$k=$v"; fi
  done < "$1"
}
load /data/secrets.env
load /data/stalwart-admin.env
if [[ -z ${DATABASE_URL:-} && -n ${PG_PASSWORD:-} ]]; then
  export DATABASE_URL="postgres://poposta:$PG_PASSWORD@127.0.0.1:5432/poposta"
fi
unset PG_PASSWORD STALWART_RECOVERY_PASSWORD
export POPOSTA_STATE_DIR=${POPOSTA_STATE_DIR:-/data/poposta}
exec /usr/local/lib/poposta/poposta-server "$@"
