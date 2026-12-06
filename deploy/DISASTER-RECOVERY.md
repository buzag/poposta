# Disaster recovery

What to back up, where it is, and how to get a working PoPosta back after
losing the server, a broken upgrade or a damaged database.

## Where the data is

PoPosta keeps its own data in Postgres; the mail is in Stalwart. Where
Stalwart keeps it depends on the install:

| | Live server / `deploy/dev` (Stalwart on Postgres) | All-in-one image (Stalwart on RocksDB) |
| --- | --- | --- |
| PoPosta: users, mailboxes, roles, assignments, notes, drafts, contacts, bots, keys, settings, sign-in provider, backup settings, push key, audit log | Postgres database `poposta` | `/data/postgres` (database `poposta`) |
| Mail, attachments, folders, mail accounts and passwords, domains, **DKIM keys**, spam training, Stalwart settings | Postgres database `stalwart` (mail files in its table `t`) | **`/data/stalwart/db`** (RocksDB) |
| Stalwart's `config.json`: only says where its store is (with the Postgres password) | Docker volume `poposta_stalwart-etc` | `/data/stalwart/config.json` |
| Passwords and keys PoPosta and Stalwart start with | `deploy/dev/poposta.env`, `deploy/dev/stalwart-admin.env` | `/data/secrets.env`, `/data/stalwart-admin.env` |
| HTTPS certificate | Docker volume `poposta-acme` | `/data/acme` |

The certificate needs no backup: PoPosta gets a new one from Let's Encrypt on
its first start. `mail_index` in the `poposta` database is only a cache and
rebuilds itself from Stalwart.

### What Admin → Backup covers

The S3 backup is a dump of the **Postgres server** (`pg_dumpall`; incremental
mode uploads Stalwart's mail files separately and once each).

- **Stalwart on Postgres:** everything above except the env files and
  `config.json`. This is a complete backup.
- **All-in-one image:** only the `poposta` database. **The mail, the mail
  accounts, the domains and the DKIM keys are in RocksDB and are not in it.**
  The Backup page says so. Back up the whole `/data` volume as well (see
  below); that volume archive is what you restore from.

### Keep these outside the server

They're not in any backup, and a restore doesn't work without them. Keep them
in a password manager or another vault, and update the copy when they change:

- the env files (`poposta.env` + `stalwart-admin.env`, or `secrets.env` +
  `stalwart-admin.env` from the image). The database dump restores the
  Postgres role's **old** password and Stalwart's **old** admin and service
  passwords, so the server must start with the old values;
- Stalwart's `config.json` (Stalwart on Postgres; 365 bytes);
- the S3 address, bucket, access key and secret (also stored in the
  `poposta` database, but you need them to download it);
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

## Backing up the all-in-one image

The volume must be copied with the container stopped. A live copy of Postgres
or RocksDB files can be unusable. A daily stop costs about a minute of
downtime; mail arriving then is retried by the senders.

```bash
docker stop poposta
docker run --rm --entrypoint tar -v poposta:/data -v /srv/backup:/backup ghcr.io/buzag/poposta:0.4.2 \
  --numeric-owner -czf /backup/poposta-data-$(date +%F).tar.gz -C /data .
docker start poposta
```

Use the image tag the server runs. Then copy the archive off the server,
encrypted (restic, rclone crypt, borg…). It holds every mail and the internal
passwords.

A snapshot of the disk or filesystem (cloud volume snapshot, LVM, ZFS,
btrfs) taken while the container runs is also fine. It is crash-consistent,
and both Postgres and RocksDB recover from that on start.

## Restore: Stalwart on Postgres (the live server)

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

Check out the release or commit the backup was made with (`git checkout v0.4.2`).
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
`docker run --rm --network host --env-file poposta.env --entrypoint poposta-server ghcr.io/buzag/poposta:0.4.2 restore-mail-files 2026-12-06-030000`.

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

## Restore: the all-in-one image

Restore the volume archive into an empty volume and start the **same image
version** it came from:

```bash
docker rm -f poposta                      # if it still exists
docker volume rm poposta                  # only if it is damaged; this deletes it
docker volume create poposta
docker run --rm --entrypoint tar -v poposta:/data -v /srv/backup:/backup ghcr.io/buzag/poposta:0.4.2 \
  --numeric-owner -xzpf /backup/poposta-data-2026-12-06.tar.gz -C /data
docker run -d --name poposta --restart unless-stopped -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com ghcr.io/buzag/poposta:0.4.2
```

The archive contains `secrets.env` and `stalwart-admin.env`, so nothing else
needs to be put back. Upgrade to a newer image only after the restored server
works.

An S3 backup on its own can't rebuild an all-in-one server: it has no mail.
Load one only into a server restored from a volume archive of the **same
time**, otherwise PoPosta and Stalwart disagree about which mail exists.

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
version (`git checkout v0.4.1` + `./run.sh release`, or the previous image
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
docker run -d --name restore-test -e POSTGRES_PASSWORD=test -p 127.0.0.1:55432:5432 postgres:17-alpine
gunzip -c poposta-2026-12-06-030000.sql.gz | docker exec -i restore-test psql -q -U postgres -d postgres
docker exec restore-test psql -U postgres -d poposta -c "SELECT count(*) AS users FROM users"
```

For an incremental backup, also restore the mail files into it and compare
the count of `t` in the `stalwart` database with the live one:

```bash
docker run --rm --network host -e DATABASE_URL=postgres://postgres:test@127.0.0.1:55432/poposta \
  -e STALWART_SERVICE_USER=x -e STALWART_SERVICE_SECRET=x -e STALWART_ADMIN_USER=x -e STALWART_ADMIN_SECRET=x \
  --entrypoint poposta-server ghcr.io/buzag/poposta:0.4.2 restore-mail-files 2026-12-06-030000
docker rm -f restore-test
```
