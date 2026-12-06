# Install PoPosta

PoPosta runs as **one Docker container**: the web app, its own mail server
([Stalwart](https://stalw.art)), a Postgres database and an HTTPS certificate
from Let's Encrypt. This guide takes you from an empty server to a team
reading mail, in about half an hour. Most of that is waiting for DNS.

- [What you need](#what-you-need)
- [1. Point a name at your server](#1-point-a-name-at-your-server)
- [2. Start PoPosta](#2-start-poposta)
- [3. Sign in for the first time](#3-sign-in-for-the-first-time)
- [4. Publish your domain's mail records](#4-publish-your-domains-mail-records)
- [5. Create mailboxes and invite your team](#5-create-mailboxes-and-invite-your-team)
- [6. Turn on backups](#6-turn-on-backups)
- [Upgrading](#upgrading) · [Troubleshooting](#troubleshooting) · [Reference](#reference)

## What you need

| | |
| --- | --- |
| **A server** | Any Linux machine with Docker and a fixed public IP address. 1 CPU and 1 GB of RAM are enough to start: a small team uses about 300 MB. Disk: 10 GB plus your mail. Intel/AMD (amd64) or ARM (arm64). |
| **A domain** | One you can add DNS records to, e.g. `example.com`, and a name for the server, e.g. `mail.example.com`. |
| **Open ports** | **25** (mail, in *and* out) and **443** (the web app). Some hosting providers block outgoing port 25 by default; ask them to open it. |
| **Reverse DNS** | Your hosting provider must let you set the IP address's reverse DNS (PTR) to `mail.example.com`. Without it, other mail servers distrust your mail. |
| **A sign-in provider** | People sign in with an OpenID Connect provider you already use or run: Zitadel, Keycloak, Authentik and others. You set it up in step 3. |

> **Your domain's mail goes to PoPosta.** PoPosta receives all mail for the
> domains you add to it. If people's personal mail for `example.com` stays at
> Google or Microsoft, give PoPosta its own domain or a subdomain
> (`help.example.com`) instead.

## 1. Point a name at your server

At your DNS provider, add an **A record**: `mail.example.com` → your
server's IP address. At your hosting provider, set the IP address's
**reverse DNS** to `mail.example.com`.

Check it from your laptop (it can take a few minutes to show up):

```bash
dig +short mail.example.com
```

## 2. Start PoPosta

On the server:

```bash
docker run -d --name poposta --restart unless-stopped \
  -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com \
  -e POPOSTA_FIRST_ADMIN=you@example.com \
  ghcr.io/buzag/poposta:0.2
```

- `POPOSTA_PUBLIC_URL` is the address your team opens. PoPosta gets its
  HTTPS certificate for it on its own.
- `POPOSTA_FIRST_ADMIN` is your email address: you become the first admin.
- `:0.2` follows the 0.2 releases. Use `:latest` for the newest release.
- Everything PoPosta stores lives in the `poposta` volume.

The first start takes about a minute: it sets up the database and the mail
server.

## 3. Sign in for the first time

```bash
docker logs poposta
```

The log shows two things, once:

- **An admin key** (`ppb_…`) with a ready-made command for your AI
  assistant. Copy it now: it is not shown again.
- **A setup link** that signs you in to the web app as the first admin.

Pick either way to continue:

**With an AI assistant (Claude Code, Codex, Hermes…).** Run the command from
the log, for example:

```bash
claude mcp add --transport http poposta-admin https://mail.example.com/mcp --header "Authorization: Bearer ppb_…"
```

Then just ask: *"Set up PoPosta for example.com: tell me which DNS records to
publish, create support@ and info@, and invite anna@example.com to support@
as a User."*

**In the browser.** Open the setup link, go to **Admin → System settings**,
enter your sign-in provider (issuer URL, client ID, client secret) and press
**Save and test sign-in**. In your provider, allow the redirect address
`https://mail.example.com/auth/callback`.

Lost the admin key? `docker exec poposta poposta-server admin-key` makes a
new one.

## 4. Publish your domain's mail records

Open **Admin → Mailboxes**: each domain lists the DNS records it needs, ready
to copy (or ask your assistant: *"Which DNS records do I need?"*). Publish
all of them:

| Record | Why |
| --- | --- |
| **MX** | Mail for your domain arrives at PoPosta. |
| **SPF** | Says your server may send for your domain. |
| **DKIM** (two keys) | Signs your mail so it can't be forged. Publish both: Gmail checks the RSA one. |
| **DMARC** | Tells others what to do with forged mail, and sends you reports. |
| **TLS-RPT**, **MTA-STS** | Encrypted delivery, and reports when it fails. Optional but recommended. |

For MTA-STS also add a CNAME `mta-sts.example.com` → `mail.example.com`, run
`docker restart poposta` (PoPosta adds that name to its certificate), then
publish the `_mta-sts` record from the list.

Every mailbox has a **Server health** page that checks these records in
plain words. When everything is green, send a test mail to Gmail and back.

## 5. Create mailboxes and invite your team

In **Admin → Mailboxes**, create your shared mailboxes (support@, info@…)
and invite people with a role:

| Role | Can |
| --- | --- |
| Viewer | Read and search. |
| Drafter | Also write drafts for others to review. Can't send. |
| User | Also send, archive, label and assign. |
| Manager | Also manage the mailbox's people, bots and settings, and delete mail forever from Trash. |

People sign in with your sign-in provider. On a phone, open the address and
choose **Add to Home Screen**, then turn on notifications in the account
menu (iPhone and iPad need iOS 16.4 or newer).

Want an AI assistant to help? **Admin → Bots and API keys → New bot**: give
it a name and a role (Drafter is a good start: it drafts, a person sends).
See [Bots, the API and MCP](FEATURES.md#bots-the-api-and-mcp).

## 6. Turn on backups

**Admin → Backup** copies everything, mail included, to any S3-compatible
storage every day. Also keep a copy of the generated internal passwords
somewhere safe, away from the server:

```bash
docker cp poposta:/data/secrets.env ./poposta-secrets.env
```

[DISASTER-RECOVERY.md](deploy/DISASTER-RECOVERY.md) shows how to restore,
step by step. Try it once before you need it.

## Upgrading

Back up first (**Admin → Backup → Back up now**): database changes only go
forward. Then pull the new image and start it with the same command:

```bash
docker pull ghcr.io/buzag/poposta:0.2
```

```bash
docker rm -f poposta
```

Then run the `docker run` command from step 2 again. Your data stays in the
volume. `docker exec poposta poposta-server --version` shows the running
version.

## Troubleshooting

| Problem | Check |
| --- | --- |
| No HTTPS certificate | The A record points at this server and port 443 is reachable from the internet. `docker logs poposta` shows the certificate steps. To test without hitting Let's Encrypt's limits, add `-e POPOSTA_ACME_STAGING=true`. |
| No mail arrives | The MX record, and that port 25 is open in your firewall and at your provider. Server health shows what it sees. |
| Mail lands in spam or bounces | SPF, DKIM, DMARC and reverse DNS on Server health, and the spam blocklist checks there. Outgoing port 25 must be open at your provider. |
| People can't sign in | The redirect address `https://<your address>/auth/callback` is allowed in your provider, and **Save and test sign-in** passed. |
| Something else | `docker logs poposta`, and the audit log in Admin. Open an issue on GitHub with what you see. |

## Reference

### Settings

| Variable | Default | |
| --- | --- | --- |
| `POPOSTA_PUBLIC_URL` | `http://localhost:3000` | The address people open. With `https://`, PoPosta serves HTTPS on 443 with a Let's Encrypt certificate and cookies are secure-only. |
| `POPOSTA_FIRST_ADMIN` | | Email of the first PoPosta admin. Required unless `OIDC_*` is set. |
| `POPOSTA_TLS` | `auto` | `off` when a reverse proxy handles HTTPS in front of port 3000. |
| `POPOSTA_ACME_EMAIL` | | Contact address for Let's Encrypt (certificate expiry warnings). |
| `POPOSTA_ACME_STAGING` | `false` | `true` for Let's Encrypt test certificates. |
| `POPOSTA_HTTPS_ADDR` | `0.0.0.0:443` | Where built-in HTTPS listens. |
| `POPOSTA_MAIL_HOSTNAME` | host of the public URL | Mail server name (SMTP greeting, TLS). First start only. |
| `POPOSTA_MAIL_DOMAIN` | the hostname without its first label | First mail domain (`mail.example.com` → `example.com`). First start only; add more domains in Admin. |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | | Start with this sign-in provider instead of the setup link. |
| `STALWART_ACME` | `false` | `true` lets Stalwart get its own certificate over port 443. Only with `POPOSTA_TLS=off`: with built-in HTTPS, PoPosta holds 443, moves Stalwart's HTTPS listener to 8443 and gives Stalwart its certificate. |
| `DATABASE_URL` | bundled Postgres | Use your own Postgres instead. |
| `STALWART_URL` | bundled Stalwart | Use your own Stalwart 1.2 instead; then also set `STALWART_ADMIN_USER`, `STALWART_ADMIN_SECRET`, `STALWART_SERVICE_USER` and `STALWART_SERVICE_SECRET`. |
| `STALWART_DATABASE_URL` | the bundled Postgres | Where a new bundled Stalwart keeps its data (`postgres://user:password@host/stalwart`). With your own `DATABASE_URL` and no `STALWART_DATABASE_URL`, it uses RocksDB in `/data/stalwart/db`. First start only. |

### Ports

| Port | |
| --- | --- |
| 443 | Web app, API and MCP over HTTPS, and the Let's Encrypt check. |
| 25 | Incoming mail (SMTP). |
| 3000 | Plain HTTP for a reverse proxy and the health check; with built-in HTTPS it redirects to 443. |

Nobody reads mail over IMAP, so 143 and 993 stay closed. Never publish
Stalwart's 8080: it is the internal management API.

### Data

Everything lives in the `/data` volume: `secrets.env` (generated internal
passwords), `postgres/` with the databases `poposta` and `stalwart` (the
mail), and `stalwart/config.json`. Admin → Backup therefore holds everything,
mail included. Images set up before 0.1.0 keep the mail in RocksDB
(`/data/stalwart/db`) instead: back up their whole volume.

### Behind a reverse proxy

Set `-e POPOSTA_TLS=off`, publish `-p 3000:3000` instead of 443, and let
Caddy, Traefik or nginx handle HTTPS. The proxy must pass WebSockets
(`/api/v1/live`). SMTP (25) still goes straight to the container. Stalwart
then needs a certificate of its own for STARTTLS (`STALWART_ACME`, or one you
add); a self-signed one works between mail servers, but not with MTA-STS.

### Firewall

Only 25 and 443 need to be public. To keep the web app private, leave 443
closed, reach it over a VPN and set `POPOSTA_TLS=off`. Keep SSH and port
8080 private. [deploy/firewall/](deploy/firewall/) has an nftables example
that opens only SMTP, HTTPS and WireGuard.

### Mail server details

- **Spam:** messages scoring above 5 go to Spam; marking spam in PoPosta
  moves it to the mail server's Junk folder.
- **MTA-STS** starts in `testing` mode. Switch it to `enforce` after a week
  of clean TLS reports (Server health → Reports).
- **DKIM keys** are rotated only with Stalwart's automatic DNS management;
  with DNS edited by hand they stay as they are.

### Command-line helpers

```bash
docker exec poposta poposta-server admin-key --name "My laptop" --expires-days 90
```

```bash
docker exec poposta poposta-server create-mailbox info@example.com --name "Example" --manager you@example.com
```

### Without Docker

Each [release](https://github.com/buzag/poposta/releases) has a tarball with
the binary, a systemd unit and its own
[install notes](deploy/release/INSTALL.md), for running PoPosta next to your
own Postgres and Stalwart.
