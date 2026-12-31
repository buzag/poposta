# PoPosta

**Shared inboxes for small teams, self-hosted.** Every mailbox is a group
inbox (support@, hello@, billing@): the team reads, replies and organizes
together, sees who is looking at what, and hands drafts to each other. Bots
and AI assistants work in it too, under their own name and key, over MCP.

One container runs everything: PoPosta, Postgres 18 and the
[Stalwart](https://stalw.art) mail server, set up on first start.

- Source, docs and issues: <https://github.com/buzag/poposta>
- Project page: <https://buzag.github.io/poposta/>
- Also on GitHub's registry: `ghcr.io/buzag/poposta`

> Status: young and in active development (0.x). Back up before upgrading:
> database migrations only go forward.

## What you get

- **Gmail habits:** archive, labels, stars, search operators, undo; side menu
  or top tabs, reading pane, light and dark.
- **Team awareness:** live presence ("Judit is replying"), shared drafts with
  one editor at a time, roles per mailbox (Viewer, Drafter, User, Manager).
- **Nothing falls through:** a Waiting for reply folder and response-time
  statistics in working hours.
- **Bots and AI:** each bot has its own key and role; Claude, Codex or other
  assistants connect over MCP to read mail, draft replies, or set up the
  whole server (domains, mailboxes, people) for you.
- **Server health:** mail server, disk, queue, blocklists, DNS (SPF, DKIM,
  DMARC, MTA-STS, TLS-RPT), and DMARC / TLS reports read automatically.
- **HTTPS built in:** Let's Encrypt certificate on port 443, shared with the
  mail server for STARTTLS and MTA-STS.
- **Installable app** with new-mail notifications on iPhone, iPad, Android.
- **Backups** to any S3-compatible storage, mail included.

## Quick start

Point a DNS name (e.g. `mail.example.com`) at the server, then:

```bash
docker run -d --name poposta --restart unless-stopped \
  -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com \
  poposta/poposta:latest
```

On first start PoPosta leaves two secrets in the volume (root only, not in
the log):

- a **setup link**: `docker exec poposta cat /data/poposta/setup-link.txt`.
  Open it, connect your OIDC sign-in provider (Zitadel, Keycloak, Authentik,
  …) in Admin → System settings, and sign in there with your own account.
  The first person who signs in becomes the admin.
- an **admin key** (`ppb_…`) for your AI assistant:
  `docker exec poposta cat /data/poposta/first-admin-key.txt`. `docker logs
  poposta` shows how to add it, e.g.
  `claude mcp add --transport http poposta-admin https://mail.example.com/mcp --header "Authorization: Bearer ppb_…"`.
  Then ask it: *"Add example.com, tell me the DNS records, create support@
  and add anna@example.com as a User."*

`docker exec poposta poposta-server doctor` checks the installation. With
an AI agent, start from https://poposta.com/install.md.

Lost admin access? `docker exec poposta poposta-server sign-in-link` prints a
one-time admin sign-in link.

## Tags

| Tag | |
| --- | --- |
| `latest` | The newest release. |
| `0.10.1`, `0.10` | A release, or the newest patch of a minor version. |
| `edge` | The newest commit on `main`. Not for production. |

Platforms: `linux/amd64`, `linux/arm64`.

## Ports

| Port | |
| --- | --- |
| 443 | Web app, API and MCP over HTTPS (also the Let's Encrypt challenge). |
| 25 | Incoming mail (SMTP). |
| 3000 | Plain HTTP, for a reverse proxy (`POPOSTA_TLS=off`); otherwise it redirects to 443. |

IMAP is not used. Don't publish Stalwart's management port 8080.

## Volume

Everything lives in `/data`: generated internal passwords (`secrets.env`,
keep a copy elsewhere), Postgres with PoPosta's data and the mail, and
Stalwart's config. Admin → Backup copies it to S3 storage; the
[disaster recovery guide](https://github.com/buzag/poposta/blob/main/deploy/DISASTER-RECOVERY.md)
shows how to restore.

## Settings

| Variable | Default | |
| --- | --- | --- |
| `POPOSTA_PUBLIC_URL` | `http://localhost:3000` | The address people open. With `https://`, HTTPS on 443 with Let's Encrypt. |
| `POPOSTA_TLS` | `auto` | `off` behind a reverse proxy that handles HTTPS (publish 3000). |
| `POPOSTA_ACME_EMAIL` | | Contact address for Let's Encrypt. |
| `POPOSTA_MAIL_HOSTNAME` | host of the public URL | Mail server name. First start only. |
| `POPOSTA_MAIL_DOMAIN` | hostname without its first label | First mail domain. First start only. |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | | Start with this sign-in provider instead of the setup link. The first person who signs in becomes the admin. |
| `DATABASE_URL` | bundled Postgres | Use your own Postgres. |
| `STALWART_URL` | bundled Stalwart | Use your own Stalwart 1.2 (plus its admin and service credentials). |

Step by step, with DNS, sign-in and upgrades: the [install guide](https://github.com/buzag/poposta/blob/main/INSTALL.md).

## On a public server

Publish an A record and a matching reverse DNS (PTR) for the mail hostname,
then the MX, SPF, DKIM and DMARC records PoPosta lists for each domain. Some
hosting providers block outgoing port 25; check before you rely on sending.

## License

[FSL-1.1-ALv2](https://github.com/buzag/poposta/blob/main/LICENSE): free to
use, also in companies and in production; selling it or offering it as a
commercial hosted service needs a commercial license. Each release becomes
Apache-2.0 two years after it is published. Version 0.1.0 is AGPL-3.0-only.
The bundled Stalwart is its AGPL-3.0 community edition.
