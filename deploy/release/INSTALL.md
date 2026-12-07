# PoPosta release tarball

```
poposta-server          the server (web app, API, MCP, background jobs, migrations, CLI helpers)
site/                   the web app's files; always from the same release as the binary
poposta.env.example     settings → /etc/poposta/poposta.env (mode 0600)
poposta.service         systemd unit → /etc/systemd/system/
DISASTER-RECOVERY.md    backups and restores
```

Linux, glibc 2.36 or newer (Debian 12, Ubuntu 24.04, RHEL 10 and later).
The easier way is the Docker image `ghcr.io/buzag/poposta`, which bundles
Postgres and Stalwart; this tarball is for running them yourself.

## Install

1. Postgres 17 or newer (the Docker image uses 18): a role and database
   `poposta`. For backups, the PostgreSQL client tools (`pg_dumpall`, same
   major version or newer) and `gzip` must be on the PATH.
2. Stalwart 1.2.x (the version the release notes name). Keep its mail store
   in the same Postgres (a database `stalwart`): then PoPosta's backup holds
   the mail too. Its management port (8080) stays private; only SMTP (25)
   is public.
3. Copy the files:
   ```
   install -m 755 poposta-server /usr/local/bin/
   install -d /opt/poposta && cp -r site /opt/poposta/
   install -d -m 700 /etc/poposta && install -m 600 poposta.env.example /etc/poposta/poposta.env
   ```
   With HTTPS on 443 and no systemd: `setcap cap_net_bind_service=+ep /usr/local/bin/poposta-server`.
4. Fill in `/etc/poposta/poposta.env`. A new Stalwart can be set up by
   PoPosta (start Stalwart with `STALWART_RECOVERY_ADMIN=admin:<temporary>`,
   then run `poposta-server stalwart-bootstrap stalwart-admin.env` with
   `POPOSTA_MAIL_HOSTNAME`, `POPOSTA_MAIL_DOMAIN`, `STALWART_URL` and
   `STALWART_DATABASE_URL=postgres://poposta:…@127.0.0.1:5432/stalwart` set,
   and restart Stalwart without the recovery admin). Then, with the env file
   loaded: `poposta-server stalwart-service-account`, and with HTTPS on 443
   `poposta-server stalwart-free-https-port` (restart Stalwart if it prints
   `restart`).
5. Install `poposta.service`, then `systemctl enable --now poposta`. The
   setup link and the first admin key are in `POPOSTA_STATE_DIR`
   (`/var/lib/poposta/state/setup-link.txt` and `first-admin-key.txt`; in
   `journalctl -u poposta` without that setting). Open the link, set your sign-in provider in Admin → System settings and sign in:
   the first person who signs in becomes the admin. Lost admin access later?
   `poposta-server sign-in-link` (with the env file loaded) prints a one-time
   admin sign-in link.

## Upgrade

Back up first (Admin → Backup → Back up now): database migrations only go
forward. Replace `poposta-server` and `site/` together, then
`systemctl restart poposta`. `poposta-server --version` shows the release.
