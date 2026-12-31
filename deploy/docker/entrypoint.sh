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
  preflight|upgrade-check|version|--version|help|--help|-h) exec /usr/local/lib/poposta/poposta-server "$@" ;;
  "") ;;
  *) echo "[poposta] unknown command: $1 (the image takes preflight, upgrade-check, version or --help; for the rest use docker exec <container> poposta-server …)" >&2; exit 64 ;;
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
PG_UPGRADED=

# --- Postgres major upgrade --------------------------------------------------
# A new major Postgres (17 -> 18 in PoPosta 0.5) can't open the data folder
# of the old one, so it is converted once with pg_upgrade, in copy mode: the
# old folder is never changed, and stays as /data/postgres-<old> for going
# back to the previous image until the admin deletes it.
upgrade_postgres() {
  local old=$1 new=$PG_MAJOR
  # Used in arithmetic and in paths below, as root: a number and nothing else.
  [[ $old =~ ^[0-9]+$ ]] || die "the database in $PGDATA has no valid PG_VERSION file"
  local old_bin=/usr/lib/postgresql/$old/bin new_bin=/usr/lib/postgresql/$new/bin
  local keep=$DATA/postgres-$old work=$DATA/postgres-$new.upgrading failed=$DATA/postgres-upgrade-failed
  (( old > new )) && die "the database in $PGDATA is from Postgres $old, newer than this image's Postgres $new: use the newer PoPosta image again"
  [[ -x $old_bin/postgres ]] || die "the database in $PGDATA is from Postgres $old, which this image can't upgrade (it has Postgres $new and can upgrade from $(ls /usr/lib/postgresql | grep -vx "$new" | tr '\n' ' ')). Upgrade through an older PoPosta release first, see https://poposta.com/upgrade.md"
  [[ -e $keep ]] && die "upgrading Postgres $old to $new: $keep already exists. Move it away, or if you went back to it, see https://poposta.com/upgrade.md"
  log "upgrading the database from Postgres $old to $new (once; the old copy stays in $keep)"

  # A copy of the database must fit next to it.
  local need free
  need=$(du -sk "$PGDATA" | cut -f1)
  free=$(df -Pk "$DATA" | awk 'NR == 2 { print $4 }')
  if (( free < need + need / 10 + 200 * 1024 )); then
    die "upgrading Postgres $old to $new needs about $(( (need + need / 10) / 1024 + 200 )) MB free in /data for a copy of the database, but only $(( free / 1024 )) MB is free. Free up space and start again, or keep running the previous PoPosta image (0.4)."
  fi

  local tmp; tmp=$(mktemp -d); chown postgres "$tmp"
  rm -rf "$work" "$failed"
  # pg_upgrade needs a cleanly stopped old server; after a crash or a kill,
  # start and stop it once so it can recover.
  if ! run-as postgres "$old_bin/pg_controldata" "$PGDATA" | grep -q '^Database cluster state: *shut down$'; then
    log "the old database wasn't shut down cleanly; letting Postgres $old recover it first"
    run-as postgres "$old_bin/pg_ctl" -D "$PGDATA" -w -l "$tmp/recover.log" -o "-c listen_addresses= -c unix_socket_directories=$tmp" start >/dev/null \
      && run-as postgres "$old_bin/pg_ctl" -D "$PGDATA" -w -m fast stop >/dev/null \
      || { cat "$tmp/recover.log" >&2; die "Postgres $old could not open the old database to recover it; it is unchanged"; }
  fi
  # New clusters have data checksums by default; pg_upgrade needs the same setting as the old one.
  local checksums=--no-data-checksums
  run-as postgres "$old_bin/pg_controldata" "$PGDATA" | grep -q '^Data page checksum version: *[1-9]' && checksums=--data-checksums

  local pwfile="$tmp/pw"
  printf '%s\n' "$PG_PASSWORD" > "$pwfile"; chown postgres "$pwfile"; chmod 600 "$pwfile"
  install -d -o postgres -g postgres -m 700 "$work"
  if run-as postgres "$new_bin/initdb" -D "$work" -U poposta --pwfile="$pwfile" --auth=scram-sha-256 --encoding=UTF8 "$checksums" >/dev/null \
     && (cd "$tmp" && run-as postgres env PGPASSWORD="$PG_PASSWORD" "$new_bin/pg_upgrade" --copy \
           -b "$old_bin" -B "$new_bin" -d "$PGDATA" -D "$work" -U poposta -s "$tmp" >"$tmp/pg_upgrade.log" 2>&1); then
    # Old folder out first: if this stops halfway, the next start finishes it (below).
    mv "$PGDATA" "$keep"
    mv "$work" "$PGDATA"
    PG_UPGRADED=1
    log "database upgraded to Postgres $new. The Postgres $old copy stays in $keep for going back; delete it once everything works (see https://poposta.com/upgrade.md)"
  else
    tail -n 30 "$tmp/pg_upgrade.log" >&2 2>/dev/null || true
    local details=""
    if [[ -d $work/pg_upgrade_output.d ]]; then cp -r "$work/pg_upgrade_output.d" "$failed"; details=" The details are in $failed."; fi
    rm -rf "$work" "$tmp"
    die "upgrading the database from Postgres $old to $new failed; it is unchanged.$details Start the previous PoPosta image (0.4) to keep running, and see https://poposta.com/troubleshoot.md"
  fi
  rm -rf "$tmp"
}

# --- Postgres ----------------------------------------------------------------
if [[ -z ${DATABASE_URL:-} ]]; then
  export PGDATA=$DATA/postgres
  # An upgrade stopped between its two renames: the new folder is complete.
  for work in "$DATA"/postgres-*.upgrading; do
    if [[ -d $work && ! -e $PGDATA ]]; then
      log "finishing the interrupted Postgres upgrade"; mv "$work" "$PGDATA"
    elif [[ -d $work ]]; then
      rm -rf "$work"   # a failed attempt
    fi
  done
  # PG_VERSION belongs to the database user, and this script runs as root:
  # read it as data, and accept a version number only.
  pg_version=
  if [[ -s $PGDATA/PG_VERSION ]]; then
    pg_version=$(head -c 16 "$PGDATA/PG_VERSION" | tr -d '[:space:]')
    [[ $pg_version =~ ^[0-9]+$ ]] || die "$PGDATA/PG_VERSION does not hold a Postgres version number (it should say $PG_MAJOR, or the version this data was made with). Put the right number back and start again"
  fi
  if [[ -n $pg_version && $pg_version != "$PG_MAJOR" ]]; then
    upgrade_postgres "$pg_version"
  fi
  if [[ ! -s $PGDATA/PG_VERSION ]]; then
    log "initialising Postgres"
    install -d -o postgres -g postgres -m 700 "$PGDATA"
    pwfile=$(mktemp); chown postgres "$pwfile"; printf '%s\n' "$PG_PASSWORD" > "$pwfile"
    run-as postgres initdb -D "$PGDATA" -U poposta --pwfile="$pwfile" --auth=scram-sha-256 --encoding=UTF8 >/dev/null
    rm -f "$pwfile"
  fi
  run-as postgres postgres -D "$PGDATA" -c listen_addresses=127.0.0.1 -c shared_buffers=128MB &
  PG_PID=$!
  PIDS+=("$PG_PID")
  export PGPASSWORD=$PG_PASSWORD
  for _ in $(seq 60); do pg_isready -q -h 127.0.0.1 -U poposta -d postgres && break; sleep 1; done
  pg_isready -q -h 127.0.0.1 -U poposta -d postgres || die "Postgres did not start"
  # pg_upgrade keeps the planner statistics but not all of them; fill in the
  # rest in the background so queries are fast again soon.
  if [[ -n $PG_UPGRADED ]]; then
    (vacuumdb -h 127.0.0.1 -U poposta --all --analyze-in-stages --missing-stats-only >/dev/null 2>&1 || true) &
  fi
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
      run-as stalwart stalwart --config "$STALWART_CONF" &
    boot_pid=$!
    # Postgres when STALWART_DATABASE_URL is set (the bundled one, above),
    # else RocksDB in /data/stalwart/db.
    if [[ -n ${STALWART_DATABASE_URL:-} ]]; then store=(STALWART_DATA_PATH=); else store=(STALWART_DATA_PATH="$STALWART_DIR/db/"); fi
    env STALWART_RECOVERY_ADMIN="admin:$STALWART_RECOVERY_PASSWORD" "${store[@]}" \
      poposta-server stalwart-bootstrap "$STALWART_ADMIN_FILE" \
      || { kill "$boot_pid" 2>/dev/null; die "Stalwart setup failed"; }
    kill -TERM "$boot_pid"; wait "$boot_pid" || true
  fi
  run-as stalwart stalwart --config "$STALWART_CONF" &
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
free_port=$(poposta-server stalwart-free-https-port) || log "WARNING: could not move Stalwart's HTTPS listener off port 443; see the lines above"
if [[ ${free_port:-} == restart && -n ${STALWART_PID:-} ]]; then
  log "restarting Stalwart to free port 443"
  kill -TERM "$STALWART_PID"; wait "$STALWART_PID" || true
  keep=(); for pid in "${PIDS[@]}"; do [[ $pid == "$STALWART_PID" ]] || keep+=("$pid"); done; PIDS=("${keep[@]}")
  run-as stalwart stalwart --config "$STALWART_CONF" &
  STALWART_PID=$!
  PIDS+=("$STALWART_PID")
fi

# Internal values the app doesn't need.
unset STALWART_RECOVERY_PASSWORD PG_PASSWORD STALWART_DATABASE_URL

# --- PoPosta -------------------------------------------------------------------
run-as poposta poposta-server &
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
wait -n "${PIDS[@]}" || true   # only these: the background analyze after an upgrade may end
log "a process exited unexpectedly"
shutdown
exit 1
