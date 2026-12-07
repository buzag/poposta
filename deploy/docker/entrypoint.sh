#!/bin/bash
# PoPosta all-in-one container: bundled Postgres + Stalwart + PoPosta.
# Everything persistent lives in /data:
#   /data/secrets.env        generated passwords and first-start choices (root only)
#   /data/postgres/          bundled Postgres (skipped when DATABASE_URL is set): databases
#                            poposta and stalwart (the mail, so Admin → Backup holds everything)
#   /data/acme/              Let's Encrypt certificates (built-in HTTPS)
#   /data/poposta/           setup-link.txt and first-admin-key.txt, for the admin (root only)
#   /data/stalwart/          bundled Stalwart's config.json (skipped when STALWART_URL is set);
#                            installs set up before 0.1.0 keep their mail here in RocksDB (db/)
set -eu

# Commands that need no installation: `docker run --rm --network host
# ghcr.io/buzag/poposta preflight --hostname mail.example.com`.
case "${1:-}" in
  preflight|upgrade-check|version|--version) exec /usr/local/lib/poposta/poposta-server "$@" ;;
  "") ;;
  *) echo "[poposta] unknown command: $1 (the image takes preflight, upgrade-check or version; for the rest use docker exec <container> poposta-server …)" >&2; exit 64 ;;
esac

DATA=/data
SECRETS=$DATA/secrets.env
STALWART_DIR=$DATA/stalwart
STALWART_CONF=$STALWART_DIR/config.json
STALWART_ADMIN_FILE=$DATA/stalwart-admin.env

log() { echo "[poposta] $*"; }
die() { echo "[poposta] ERROR: $*" >&2; exit 1; }
random() { head -c 48 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c "${1:-32}"; }

# Values from the environment win; the file fills in the rest.
load_env_file() {
  local k v
  while IFS='=' read -r k v; do
    [[ -z $k || $k == \#* ]] && continue
    if [[ -z ${!k:-} ]]; then export "$k=$v"; fi
  done < "$1"
  return 0
}

mkdir -p "$DATA"
chmod 755 "$DATA"
# Written by the unprivileged app: its Let's Encrypt certificates, and the
# files it leaves for the admin instead of the log (setup link, first admin key).
install -d -o poposta -g poposta -m 700 "$DATA/acme" "$DATA/poposta"
chown -R poposta:poposta "$DATA/acme" "$DATA/poposta"
export POPOSTA_STATE_DIR=${POPOSTA_STATE_DIR:-$DATA/poposta}

# --- First-start choices and secrets -----------------------------------------
export POPOSTA_PUBLIC_URL=${POPOSTA_PUBLIC_URL:-http://localhost:3000}
POPOSTA_PUBLIC_URL=${POPOSTA_PUBLIC_URL%/}
if [[ ! -f $SECRETS ]]; then
  host=${POPOSTA_PUBLIC_URL#*://}; host=${host%%/*}; host=${host%%:*}
  mail_host=${POPOSTA_MAIL_HOSTNAME:-$host}
  if [[ -n ${POPOSTA_MAIL_DOMAIN:-} ]]; then
    mail_domain=$POPOSTA_MAIL_DOMAIN
  elif [[ $mail_host == *.*.* ]]; then
    mail_domain=${mail_host#*.}          # mail.example.com -> example.com
  elif [[ $mail_host == *.* ]]; then
    mail_domain=$mail_host
  else
    mail_domain=poposta.test             # localhost: a placeholder, add real domains in Admin
    log "no mail domain in POPOSTA_PUBLIC_URL; using $mail_domain (set POPOSTA_MAIL_DOMAIN on first start to choose)"
  fi
  umask 077
  cat > "$SECRETS" <<EOF
# Generated on first start. Keep this file: it holds the internal passwords.
POPOSTA_MAIL_HOSTNAME=$mail_host
POPOSTA_MAIL_DOMAIN=$mail_domain
STALWART_SERVICE_USER=poposta-svc@$mail_domain
STALWART_SERVICE_SECRET=$(random)
STALWART_RECOVERY_PASSWORD=$(random)
PG_PASSWORD=$(random)
POPOSTA_URL_SECRET=$(random 48)
EOF
  umask 022
  log "first start: mail domain $mail_domain, hostname $mail_host"
fi
load_env_file "$SECRETS"

PIDS=()

# --- Postgres ----------------------------------------------------------------
if [[ -z ${DATABASE_URL:-} ]]; then
  export PGDATA=$DATA/postgres
  if [[ ! -s $PGDATA/PG_VERSION ]]; then
    log "initialising Postgres"
    install -d -o postgres -g postgres -m 700 "$PGDATA"
    pwfile=$(mktemp); chown postgres "$pwfile"; printf '%s\n' "$PG_PASSWORD" > "$pwfile"
    gosu postgres initdb -D "$PGDATA" -U poposta --pwfile="$pwfile" --auth=scram-sha-256 --encoding=UTF8 >/dev/null
    rm -f "$pwfile"
  fi
  gosu postgres postgres -D "$PGDATA" -c listen_addresses=127.0.0.1 -c shared_buffers=128MB &
  PG_PID=$!
  PIDS+=("$PG_PID")
  export PGPASSWORD=$PG_PASSWORD
  for _ in $(seq 60); do pg_isready -q -h 127.0.0.1 -U poposta -d postgres && break; sleep 1; done
  pg_isready -q -h 127.0.0.1 -U poposta -d postgres || die "Postgres did not start"
  if [[ -z $(psql -h 127.0.0.1 -U poposta -d postgres -Atc "SELECT 1 FROM pg_database WHERE datname = 'poposta'") ]]; then
    createdb -h 127.0.0.1 -U poposta poposta
  fi
  # A new bundled Stalwart keeps its data in this Postgres too.
  if [[ -z ${STALWART_URL:-} && ! -f $STALWART_ADMIN_FILE && ! -f $STALWART_CONF && -z ${STALWART_DATABASE_URL:-} ]]; then
    if [[ -z $(psql -h 127.0.0.1 -U poposta -d postgres -Atc "SELECT 1 FROM pg_database WHERE datname = 'stalwart'") ]]; then
      createdb -h 127.0.0.1 -U poposta stalwart
    fi
    export STALWART_DATABASE_URL="postgres://poposta:$PG_PASSWORD@127.0.0.1:5432/stalwart"
  fi
  unset PGPASSWORD
  export DATABASE_URL="postgres://poposta:$PG_PASSWORD@127.0.0.1:5432/poposta"
fi

# --- Stalwart ----------------------------------------------------------------
if [[ -z ${STALWART_URL:-} ]]; then
  export STALWART_URL=http://127.0.0.1:8080
  install -d -o stalwart -g stalwart -m 700 "$STALWART_DIR"
  if [[ ! -f $STALWART_ADMIN_FILE ]]; then
    [[ -f $STALWART_CONF ]] && die "$STALWART_CONF exists but $STALWART_ADMIN_FILE is missing; restore it from a backup"
    log "setting up Stalwart (first start)"
    STALWART_RECOVERY_ADMIN="admin:$STALWART_RECOVERY_PASSWORD" \
      gosu stalwart stalwart --config "$STALWART_CONF" &
    boot_pid=$!
    # Postgres when STALWART_DATABASE_URL is set (the bundled one, above),
    # else RocksDB in /data/stalwart/db.
    if [[ -n ${STALWART_DATABASE_URL:-} ]]; then store=(STALWART_DATA_PATH=); else store=(STALWART_DATA_PATH="$STALWART_DIR/db/"); fi
    env STALWART_RECOVERY_ADMIN="admin:$STALWART_RECOVERY_PASSWORD" "${store[@]}" \
      poposta-server stalwart-bootstrap "$STALWART_ADMIN_FILE" \
      || { kill "$boot_pid" 2>/dev/null; die "Stalwart setup failed"; }
    kill -TERM "$boot_pid"; wait "$boot_pid" || true
  fi
  gosu stalwart stalwart --config "$STALWART_CONF" &
  STALWART_PID=$!
  PIDS+=("$STALWART_PID")
fi
if [[ -f $STALWART_ADMIN_FILE ]]; then load_env_file "$STALWART_ADMIN_FILE"; fi
: "${STALWART_ADMIN_USER:?set STALWART_ADMIN_USER for an external Stalwart}"
: "${STALWART_ADMIN_SECRET:?set STALWART_ADMIN_SECRET for an external Stalwart}"
export STALWART_ADMIN_USER STALWART_ADMIN_SECRET STALWART_SERVICE_USER STALWART_SERVICE_SECRET POPOSTA_URL_SECRET
poposta-server stalwart-service-account || die "could not create the Stalwart service account"
# Built-in HTTPS (https:// public URL) needs port 443, which Stalwart's
# default HTTPS listener holds: move that one to 8443 and restart Stalwart.
if [[ $(poposta-server stalwart-free-https-port) == restart && -n ${STALWART_PID:-} ]]; then
  log "restarting Stalwart to free port 443"
  kill -TERM "$STALWART_PID"; wait "$STALWART_PID" || true
  keep=(); for pid in "${PIDS[@]}"; do [[ $pid == "$STALWART_PID" ]] || keep+=("$pid"); done; PIDS=("${keep[@]}")
  gosu stalwart stalwart --config "$STALWART_CONF" &
  STALWART_PID=$!
  PIDS+=("$STALWART_PID")
fi

# Internal values the app doesn't need.
unset STALWART_RECOVERY_PASSWORD PG_PASSWORD STALWART_DATABASE_URL

# --- PoPosta -------------------------------------------------------------------
gosu poposta poposta-server &
PIDS+=("$!")

shutdown() {
  trap - TERM INT
  log "stopping"
  local n=${#PIDS[@]}
  # App and Stalwart first, Postgres last ("fast" shutdown on SIGINT).
  for ((i = n - 1; i >= 0; i--)); do
    pid=${PIDS[i]}
    if [[ ${PG_PID:-} == "$pid" ]]; then kill -INT "$pid" 2>/dev/null || true; else kill -TERM "$pid" 2>/dev/null || true; fi
    wait "$pid" 2>/dev/null || true
  done
}
trap 'shutdown; exit 0' TERM INT

# If any process ends, stop the rest; Docker's restart policy brings it back.
wait -n || true
log "a process exited unexpectedly"
shutdown
exit 1
