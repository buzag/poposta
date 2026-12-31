# Disaster recovery

What to back up, where it is, and how to get a working PoPosta back after
losing the server, a broken upgrade or a damaged database.

## Where the data is

PoPosta keeps its own data in Postgres; the mail is in Stalwart, which keeps
it in Postgres as well, in a database of its own:

| | Live server / `deploy/dev` | All-in-one image |
| --- | --- | --- |
| PoPosta: users, mailboxes, roles, assignments, notes, drafts, contacts, bots, keys, settings, sign-in provider, backup settings, push key, audit log | Postgres database `poposta` | `/data/postgres`, database `poposta` |
| Mail, attachments, folders, mail accounts and passwords, domains, DKIM keys, spam training, Stalwart settings | Postgres database `stalwart` (mail files in its table `t`) | `/data/postgres`, database `stalwart` |
| Stalwart's `config.json`: only says where its database is (with the Postgres password) | Docker volume `poposta_stalwart-etc` | `/data/stalwart/config.json` |
| Passwords and keys PoPosta and Stalwart start with | `deploy/dev/poposta.env`, `deploy/dev/stalwart-admin.env` | `/data/secrets.env`, `/data/stalwart-admin.env` |
| HTTPS certificate | Docker volume `poposta-acme` | `/data/acme` |

The certificate needs no backup: PoPosta gets a new one from Let's Encrypt on
its first start. `mail_index` in the `poposta` database is only a cache and
rebuilds itself from Stalwart.

### What Admin → Backup covers

The S3 backup is a dump of the whole Postgres server (`pg_dumpall`;
incremental mode uploads Stalwart's mail files separately and once each), so
it holds everything above except the env files, `config.json` and the
certificate.

**All-in-one images set up before 0.1.0** keep Stalwart's data in RocksDB
(`/data/stalwart/db`), and the S3 backup has **no mail, mail accounts,
domains or DKIM keys** for them; Admin → Backup says so. They stay that way
after an upgrade. Back up their whole `/data` volume (see
[below](#backing-up-the-all-in-one-volume)) and restore from that, or move to
a new install and copy the mail over.

### Keep these outside the server

They're not in any backup, and a restore doesn't work without them. Keep them
in a password manager or another vault, and update the copy when they change:

- the env files (`poposta.env` + `stalwart-admin.env`, or `secrets.env` +
  `stalwart-admin.env` from the image's `/data`). The database dump restores
  the Postgres role's **old** password and Stalwart's **old** admin and
  service passwords, so the server must start with the old values;
- Stalwart's `config.json` (365 bytes);
- the S3 address, bucket, access key and secret (also stored in the
  `poposta` database, but you need them to download it);
- the CA file, if `POPOSTA_EXTRA_CA_FILE` is set (the S3 server has a
  certificate from your own certificate authority);
- the `docker run` command or `compose.yaml` the server runs with, and the
  PoPosta version (`docker exec poposta-app target/release/poposta-server --version`,
  or the image tag);
- DNS (MX, SPF, DKIM, DMARC, the mail A record) and the PTR at the hosting
  provider. The DKIM keys themselves are in Stalwart's data and come back
  with it.

### How much you can lose

- **Mail sent to you while the server is down is not lost:** sending servers
  retry for up to about 5 days. Restore within that time with the same MX and
  it arrives.
- **Mail received, sent or changed since the last backup is lost:** up to
  one day with daily backups. Run "Back up now" before upgrades and other
  risky changes.

## Backing up the all-in-one volume

Not needed when the S3 backup runs, except for images set up before 0.1.0
(RocksDB). It is still the fastest way back on the same kind of server: one
archive, nothing to rebuild.

The volume must be copied with the container stopped: a live copy of
database files can be unusable. It takes about a minute; mail arriving then
is retried by the senders.

```bash
docker stop poposta
docker run --rm --entrypoint tar -v poposta:/data -v /srv/backup:/backup ghcr.io/buzag/poposta:0.10.0 \
  --numeric-owner -czf /backup/poposta-data-$(date +%F).tar.gz -C /data .
docker start poposta
```

Use the image tag the server runs. Then copy the archive off the server,
encrypted (restic, rclone crypt, borg…): it holds every mail and the
internal passwords.

A snapshot of the disk or filesystem (cloud volume snapshot, LVM, ZFS,
btrfs) taken while the container runs is also fine: it is crash-consistent,
and both Postgres and RocksDB recover from that on start.

## Restore from S3: the live server (`deploy/dev`)

The same steps work on the same server (damaged database, bad upgrade) and on
a new one. Restoring replaces **everything** in the Postgres server with the
backup.

**1. A server to restore onto** (new server only). Docker, the repository in
`~/poposta`, the env files back in `deploy/dev/` (mode 600), the builder
image, and the firewall from `deploy/firewall/`:

```bash
git clone https://github.com/buzag/poposta.git ~/poposta && cd ~/poposta/deploy/dev
docker build -t poposta-builder -f builder.Dockerfile .
```

Check out the release or commit the backup was made with (`git checkout v0.10.0`).
An older database runs fine on a newer PoPosta (migrations run on start), but
not the other way round.

**2. Download the backup** from the bucket (the provider's web page or any S3
tool): the newest `poposta-<date-time>.sql.gz`, or `poposta-latest.sql.gz` in
"One file, overwritten" mode.

**3. Stop PoPosta and Stalwart, keep Postgres running:**

```bash
docker rm -f poposta-app
cd ~/poposta/deploy/dev && docker compose stop stalwart
docker compose up -d postgres
```

**4. Load the SQL file.** It drops and recreates the databases. Errors about
the role "poposta" already existing, or the current user not being droppable,
are harmless.

```bash
gunzip -c poposta-2026-12-06-030000.sql.gz | docker exec -i poposta-postgres-1 psql -U poposta -d postgres
```

**5. Incremental backups only: put the mail files back.** PoPosta reads the
S3 settings from the database you just loaded and downloads the mail files
that backup lists. Running it again continues where it stopped.

```bash
./cargo.sh cargo leptos build --release     # new server only: build PoPosta first
docker run --rm --network host --env-file poposta.env -v poposta-target:/work/target poposta-builder \
  /work/target/release/poposta-server restore-mail-files 2026-12-06-030000
```

With a published release, the image works too, without building:
`docker run --rm --network host --env-file poposta.env --entrypoint poposta-server ghcr.io/buzag/poposta:0.10.0 restore-mail-files 2026-12-06-030000`.

**6. Stalwart's `config.json`** (new server only). Put it into the volume
before Stalwart's first start. Without it, Stalwart starts empty in setup
mode.

```bash
docker compose create stalwart
docker run --rm -i -v poposta_stalwart-etc:/etc/stalwart alpine:3 \
  sh -c 'cat > /etc/stalwart/config.json && chown 2000:2000 /etc/stalwart/config.json && chmod 600 /etc/stalwart/config.json' < config.json
```

If it's lost, write it again; only the password is secret (the Postgres
password from `DATABASE_URL`):

```json
{"@type":"PostgreSql","host":"127.0.0.1","port":5432,"database":"stalwart","authUsername":"poposta",
 "authSecret":{"@type":"Value","secret":"<postgres password>"},"useTls":false,"allowInvalidCerts":false,
 "tlsSettings":{"@type":"Default"},"connectTimeout":15000,"responseTimeout":120000,"poolMaxConnections":null,
 "poolRecyclingMethod":"fast","readReplicas":{},"options":null}
```

**7. Start everything:**

```bash
docker compose up -d stalwart
./run.sh release
```

Then do the [checks after a restore](#after-a-restore).

## Restore from S3: the all-in-one image

On a new server (or after `docker rm -f poposta` and `docker volume rm
poposta` on a damaged one):

**1. Put the secrets back first.** Create the volume and copy the kept
`secrets.env` and `stalwart-admin.env` into it, so the container starts with
the old passwords instead of making new ones. Also `config.json`, so the
container sees Stalwart as set up and doesn't create a new one:

```bash
docker volume create poposta
docker run --rm -i --entrypoint bash -v poposta:/data -v "$PWD":/in:ro ghcr.io/buzag/poposta:0.10.0 -c '
  install -m 600 /in/secrets.env /in/stalwart-admin.env /data/
  install -d -o stalwart -g stalwart -m 700 /data/stalwart
  install -o stalwart -g stalwart -m 600 /in/config.json /data/stalwart/config.json'
```

**2. Load the SQL file** into the bundled Postgres, with nothing else
running. This starts the container's Postgres alone, loads the file and stops
it (errors about the role "poposta" are harmless):

```bash
gunzip -c poposta-2026-12-06-030000.sql.gz | docker run --rm -i --entrypoint bash -v poposta:/data ghcr.io/buzag/poposta:0.10.0 -c '
  set -e; export PGDATA=/data/postgres PGPASSWORD=$(sed -n "s/^PG_PASSWORD=//p" /data/secrets.env)
  if [ ! -s $PGDATA/PG_VERSION ]; then
    install -d -o postgres -g postgres -m 700 $PGDATA; echo "$PGPASSWORD" > /tmp/pw; chown postgres /tmp/pw
    setpriv --reuid=postgres --regid=postgres --init-groups initdb -D $PGDATA -U poposta --pwfile=/tmp/pw --auth=scram-sha-256 --encoding=UTF8 >/dev/null
  fi
  setpriv --reuid=postgres --regid=postgres --init-groups pg_ctl -D $PGDATA -o "-c listen_addresses=127.0.0.1" -w start >/dev/null
  psql -q -h 127.0.0.1 -U poposta -d postgres >/dev/null
  setpriv --reuid=postgres --regid=postgres --init-groups pg_ctl -D $PGDATA -m fast -w stop >/dev/null'
```

**3. Incremental backups only: put the mail files back** (same idea: Postgres
alone, then `restore-mail-files`). If the S3 server's certificate comes from
your own certificate authority, add
`-v "$PWD/ca.crt":/etc/poposta/ca.crt:ro -e POPOSTA_EXTRA_CA_FILE=/etc/poposta/ca.crt`
after `--rm`:

```bash
docker run --rm --entrypoint bash -v poposta:/data ghcr.io/buzag/poposta:0.10.0 -c '
  set -e
  setpriv --reuid=postgres --regid=postgres --init-groups pg_ctl -D /data/postgres -o "-c listen_addresses=127.0.0.1" -w start >/dev/null
  poposta-server restore-mail-files 2026-12-06-030000
  setpriv --reuid=postgres --regid=postgres --init-groups pg_ctl -D /data/postgres -m fast -w stop >/dev/null'
```

**4. Start the container** with the same `docker run` command as before
(the same `POPOSTA_PUBLIC_URL`, and `OIDC_*` if it had them).

Tested with 0.1.0: a mail delivered before the backup was served by the
restored Stalwart, both from the SQL file and from a volume archive.

If `config.json` is lost, the container would set up a new, empty Stalwart.
Write it again before step 4 as `/data/stalwart/config.json` (owner
`stalwart`, mode 600), with the `PG_PASSWORD` from `secrets.env`:

```json
{"@type":"PostgreSql","host":"127.0.0.1","port":5432,"database":"stalwart","authUsername":"poposta",
 "authSecret":{"@type":"Value","secret":"<PG_PASSWORD>"},"useTls":false,"allowInvalidCerts":false,
 "tlsSettings":{"@type":"Default"},"connectTimeout":15000,"responseTimeout":120000,"poolMaxConnections":null,
 "poolRecyclingMethod":"fast","readReplicas":{},"options":null}
```

## Restore a volume archive (all-in-one image)

Restore it into an empty volume and start the **same image version** it came
from:

```bash
docker rm -f poposta                      # if it still exists
docker volume rm poposta                  # only if it is damaged; this deletes it
docker volume create poposta
docker run --rm --entrypoint tar -v poposta:/data -v /srv/backup:/backup ghcr.io/buzag/poposta:0.10.0 \
  --numeric-owner -xzpf /backup/poposta-data-2026-12-06.tar.gz -C /data
docker run -d --name poposta --restart unless-stopped -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com ghcr.io/buzag/poposta:0.10.0
```

The archive holds `secrets.env` and `stalwart-admin.env`, so nothing else
needs putting back. Upgrade to a newer image only after the restored server
works.

## After a restore

1. New server: point the mail A record (`mail.example.com`) to the new
   address, set the PTR at the hosting provider, open 25 and 443 (and the VPN)
   in the firewall. The DNS records for MX, SPF, DKIM and DMARC stay as they
   are.
2. Sign in. The sign-in provider is in the restored database; it only needs
   the same public URL as before (its redirect URI).
3. Admin → Server health: everything green, certificate fetched, queue
   empty.
4. Send a mail to an outside address and reply to it.
5. Admin → Backup → **Back up now**, so the next restore starts from the
   restored server.
6. Phones: push notifications keep working (the push key is in the
   database). If people reinstalled the app, they turn notifications on
   again.

## A broken upgrade

Migrations only go forward, so an older PoPosta can't run on a database a
newer one has migrated. To go back: restore the backup made **before** the
upgrade ("Back up now", or the volume archive), then start the previous
version (`git checkout v0.7.0` + `./run.sh release`, or the previous image
tag). Mail received since that backup is lost. Often fixing forward with a
patch release is the better choice.

## Something deleted by mistake

There is no restore of a single mail or mailbox. Deleted mail first goes to
Trash. For anything older, load the backup into a throwaway Postgres (below)
and look for it there. Putting single mails back by hand is possible
(Stalwart can import a `.eml`) but slow.

## Test a backup

Do this every few months, and after changing the backup settings. It doesn't
touch the live server:

```bash
docker run -d --name restore-test -e POSTGRES_PASSWORD=test -p 127.0.0.1:55432:5432 postgres:18-alpine
gunzip -c poposta-2026-12-06-030000.sql.gz | docker exec -i restore-test psql -q -U postgres -d postgres
docker exec restore-test psql -U postgres -d poposta -c "SELECT count(*) AS users FROM users"
```

For an incremental backup, also restore the mail files into it and compare
the count of `t` in the `stalwart` database with the live one:

```bash
docker run --rm --network host -e DATABASE_URL=postgres://postgres:test@127.0.0.1:55432/poposta \
  -e STALWART_SERVICE_USER=x -e STALWART_SERVICE_SECRET=x -e STALWART_ADMIN_USER=x -e STALWART_ADMIN_SECRET=x \
  --entrypoint poposta-server ghcr.io/buzag/poposta:0.10.0 restore-mail-files 2026-12-06-030000
docker rm -f restore-test
```
