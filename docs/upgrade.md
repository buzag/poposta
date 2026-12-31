# Upgrade PoPosta

For AI agents and admins. Index: [llms.txt](https://poposta.com/llms.txt).

## How versions work

- Releases are tagged `vX.Y.Z` on [GitHub](https://github.com/buzag/poposta/releases),
  with release notes. Images: `ghcr.io/buzag/poposta:X.Y.Z`, `:X.Y` (follows
  patch releases of that line) and `:latest`. Also on Docker Hub as
  `poposta/poposta`.
- When Debian publishes security fixes for packages in the image, or Postgres
  a bug-fix release, the latest release is rebuilt with them under the same
  tags (checked weekly; the
  release notes list each rebuild under *Image rebuilds*). Same PoPosta code:
  `docker pull` and start the container again to get them.
- Before 1.0, a new minor version (0.3 → 0.4) can change behaviour: read its
  release notes, especially *Upgrading from …*. Patch releases (0.4.0 →
  0.4.1) only fix things.
- **Database changes go forward only.** The new version updates the database
  when it starts; an older version can't run on it afterwards. Going back
  means restoring the backup taken before the upgrade.

## Upgrade, step by step

1. **Find out what runs and what's new.**

   ```bash
   docker exec poposta poposta-server upgrade-check
   ```

   ```bash
   docker inspect poposta --format '{{.Config.Image}}'
   ```

   Read the release notes of every version in between. Tell the user what
   changes and ask for approval: the upgrade restarts the server (about a
   minute; mail sent meanwhile is retried by the senders, nothing is lost).

2. **Check the current health** so you can tell new problems from old ones:

   ```bash
   docker exec poposta poposta-server doctor --json > doctor-before.json
   ```

3. **Back up.** In the web app: **Admin → Backup → Back up now**, and wait
   until it shows as finished. Without S3 backups configured, make a volume
   archive instead (stops the server for a minute; see
   [backup.md](https://poposta.com/backup.md#volume-archive)). Don't upgrade
   without a backup.

4. **Record the current `docker run` command** (or compose file): you need
   the same settings for the new container. `docker inspect poposta` shows
   the environment; don't print secret values from it.

5. **Pull and replace.**

   ```bash
   docker pull ghcr.io/buzag/poposta:0.10
   ```

   ```bash
   docker rm -f poposta
   ```

   Then the same `docker run` command as before, with the new tag. The volume
   keeps all data.

6. **Verify.**

   ```bash
   docker logs --tail 50 poposta
   ```

   ```bash
   docker exec poposta poposta-server doctor --json
   ```

   Compare with `doctor-before.json`: no new warnings, and the version is the
   new one. Ask the user to open the web app and to send one mail.

## Is there a newer version?

```bash
docker exec poposta poposta-server upgrade-check
```

It asks GitHub for releases newer than the running one and lists them with
their release notes (exit code 1 when a new minor version is out, which is
when security fixes stop for the old one). It changes nothing; the upgrade
itself is the steps above.

## Dry run

To see what an upgrade would change before doing it: read the release
notes, and run the new image's `doctor` against the current installation;
it reports the database updates the new version would apply, without
applying them:

```bash
docker run --rm --volumes-from poposta --network container:poposta -e POPOSTA_PUBLIC_URL=https://mail.example.com \
  --entrypoint poposta-server ghcr.io/buzag/poposta:0.10 doctor --no-dns
```

## If the upgrade goes wrong

- **The container doesn't start:** `docker logs poposta`. Often a setting
  the new version reads differently; the release notes say so.
- **Fix forward** when possible: the next patch release, or the previous
  setting.
- **Roll back:** stop the container, restore the backup from step 3
  ([backup.md](https://poposta.com/backup.md)), and start the **previous**
  image tag. Mail received after the backup is lost, so roll back only when
  fixing forward isn't possible, and with the user's approval.

## Upgrading from 0.4 to 0.5

The image moves from Postgres 17 to Postgres 18. On its first start the
0.5 image converts the database once (`pg_upgrade`), before anything else
starts; the log says `upgrading the database from Postgres 17 to 18` and,
when done, `database upgraded to Postgres 18`. Expect about a minute per few
GB of mail. Only the bundled database is converted: with your own
`DATABASE_URL` nothing changes (Postgres 17 stays supported; for backups the
`pg_dumpall` must not be older than the database).

- **Space:** the conversion copies the database, so `/data` needs free space
  of about the size of `/data/postgres` plus 10%. `doctor` shows the free
  space; without enough, the container stops with a message saying how much
  is needed, and nothing is changed.
- **The old copy** stays in `/data/postgres-17`, unchanged. `doctor` shows it
  as a note. Once mail, sign-in and the web app work, delete it to get the
  space back:

  ```bash
  docker exec poposta rm -rf /data/postgres-17
  ```

- **If the conversion fails**, the container stops and the database is
  unchanged; the details are in `/data/postgres-upgrade-failed/`. Start the
  0.4 image again with the same settings to keep running, and report the
  log ([troubleshoot.md](https://poposta.com/troubleshoot.md#reporting-a-bug)).
- **Going back to 0.4 after a successful conversion** (with the user's
  approval: mail received since the upgrade is lost): stop the container,
  swap the folders, and start the 0.4 image with the same settings:

  ```bash
  docker run --rm -v poposta:/data debian:13 sh -c 'mv /data/postgres /data/postgres-18-unused && mv /data/postgres-17 /data/postgres'
  ```

  (`-v poposta:/data` is the volume or folder of your `docker run` command.)

## Upgrading from 0.3 to 0.4

- New: private web mode (`POPOSTA_WEB_ALLOW`), `doctor`, `preflight` and
  `dns-records`, and `create-mailbox` can be run again safely.
- The setup link and the first admin key are written to
  `/data/poposta/setup-link.txt` and `/data/poposta/first-admin-key.txt`
  instead of the log.
- Fixed: with an `https://` public URL the 0.3 image stopped at start
  (*Permission denied*), because the app could not create its certificate
  folder.
