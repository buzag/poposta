# Back up and restore PoPosta

For AI agents and admins. Index: [llms.txt](https://poposta.com/llms.txt).
The complete, tested restore procedures are in
[DISASTER-RECOVERY.md](https://github.com/buzag/poposta/blob/main/deploy/DISASTER-RECOVERY.md);
this page is the overview and the parts an agent needs most.

## What to keep

| What | Where | In the S3 backup? |
| --- | --- | --- |
| Everything PoPosta knows (people, mailboxes, roles, notes, bots, settings) | Postgres database `poposta` in `/data/postgres` | Yes |
| All mail, attachments, mail domains, DKIM keys | Postgres database `stalwart` in `/data/postgres` | Yes |
| Internal passwords | `/data/secrets.env`, `/data/stalwart-admin.env` | **No**: keep a copy off the server |
| Stalwart's `config.json` | `/data/stalwart/config.json` | **No**: keep a copy (it is tiny) |
| The `docker run` command, the image tag, DNS records | — | **No**: write them down |
| HTTPS certificate | `/data/acme` | Not needed: fetched again |

Installs set up before 0.1.0 keep their mail in RocksDB instead; Admin →
Backup says so, and only a volume archive holds their mail.

## Automatic backups to S3 (recommended)

In the web app: **Admin → Backup**. Any S3-compatible storage works (AWS,
Backblaze B2, Cloudflare R2, Hetzner, MinIO…). Choose the time, how many to
keep, and the mode:

- **incremental** (default): each mail file is uploaded once; each backup
  is a small SQL file plus the list of mail files it needs;
- **copies**: a full dump each time, the newest few kept;
- **single**: one full copy, overwritten each time (versioning is the
  storage's job).

An S3 server with a certificate from your own certificate authority needs
`POPOSTA_EXTRA_CA_FILE`:
[configure.md](https://poposta.com/configure.md#a-private-certificate-authority).
Keep a copy of that file off the server: a restore needs it too.

The S3 keys are entered in the browser by an admin: an agent should not ask
for them in the conversation. `doctor` and Server health warn when the last
backup is older than 30 hours or failed.

Then keep the secrets off the server (the user runs this, on a machine of
theirs, and stores the files in a password manager or vault):

```bash
ssh root@server 'docker exec poposta cat /data/secrets.env /data/stalwart-admin.env /data/stalwart/config.json' > poposta-secrets.txt
```

## Volume archive

A copy of the whole `/data` volume, with the container stopped for about a
minute (mail arriving meanwhile is retried by the senders). Use the image
tag the server runs:

```bash
docker stop poposta
docker run --rm --entrypoint tar -v poposta:/data -v /srv/backup:/backup ghcr.io/buzag/poposta:0.10 \
  --numeric-owner -czf /backup/poposta-data-$(date +%F).tar.gz -C /data .
docker start poposta
```

The archive holds every mail and the internal passwords: move it off the
server, encrypted. A filesystem or cloud-volume snapshot taken while the
container runs is also fine (crash-consistent).

## Restore

Always ask the user first: a restore replaces the current data, and mail
received since the backup is lost (mail sent to the server while it is down
is retried by the senders for about five days).

- **From S3:** put `secrets.env`, `stalwart-admin.env` and `config.json`
  back into a new volume, load the SQL file with the container's Postgres,
  for incremental backups run `poposta-server restore-mail-files <backup>`,
  then start the container with the same `docker run` command. The exact
  commands: [DISASTER-RECOVERY.md, Restore from S3: the all-in-one image](https://github.com/buzag/poposta/blob/main/deploy/DISASTER-RECOVERY.md#restore-from-s3-the-all-in-one-image).
- **From a volume archive:** create an empty volume, unpack the archive into
  it with the same image, start the container:
  [DISASTER-RECOVERY.md, Restore a volume archive](https://github.com/buzag/poposta/blob/main/deploy/DISASTER-RECOVERY.md#restore-a-volume-archive-all-in-one-image).

After a restore: point the A record at the new server if it changed, set its
reverse DNS, run `doctor`, send a test mail, and **Back up now**.

## Test the backup

Every few months, load the latest SQL file into a throwaway Postgres and
count something. It doesn't touch the live server:
[DISASTER-RECOVERY.md, Test a backup](https://github.com/buzag/poposta/blob/main/deploy/DISASTER-RECOVERY.md#test-a-backup).
