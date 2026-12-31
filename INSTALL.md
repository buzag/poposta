# Install PoPosta

PoPosta runs as **one Docker container**: the web app, its own mail server
([Stalwart](https://stalw.art)), a Postgres database and an HTTPS certificate
from Let's Encrypt. This guide takes you from an empty server to a team
reading mail, in about half an hour. Most of that is waiting for DNS.

> **With an AI agent:** give Claude Code, Codex or another agent with
> access to your server this prompt: *"Install and securely configure
> PoPosta on my server by following https://poposta.com/install.md. Ask me
> only for information you cannot determine automatically, and verify that
> everything works before finishing."* It follows the same steps as this
> guide.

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

Optionally let PoPosta check the server first (free ports, outgoing port 25,
memory, disk, DNS). It changes nothing:

```bash
docker run --rm --network host ghcr.io/buzag/poposta:0.10 preflight --hostname mail.example.com
```

## 2. Start PoPosta

On the server:

```bash
docker run -d --name poposta --restart unless-stopped \
  -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com \
  ghcr.io/buzag/poposta:0.10
```

- `POPOSTA_PUBLIC_URL` is the address your team opens. PoPosta gets its
  HTTPS certificate for it on its own.
- `:0.10` follows the 0.10 releases. Use `:latest` for the newest release.
- To keep the web app off the internet (only your LAN or VPN), add
  `-e POPOSTA_WEB_ALLOW=…`: see [Private web app](#private-web-app).
- Everything PoPosta stores lives in the `poposta` volume.

The first start takes about a minute: it sets up the database and the mail
server.

## 3. Sign in for the first time

PoPosta leaves two secrets for you in its volume, readable only by root.
They are not in the log, which often ends up in other places.

- **A setup link** (`https://mail.example.com/setup/…`) that signs you in to
  the web app as the *setup admin*: a temporary admin, for while there is no
  sign-in provider yet.

  ```bash
  docker exec poposta cat /data/poposta/setup-link.txt
  ```

- **An admin key** (`ppb_…`) for your AI assistant: a bot with full admin
  rights. Store it in your password manager, then delete the file
  (`docker exec poposta rm /data/poposta/first-admin-key.txt`).

  ```bash
  docker exec poposta cat /data/poposta/first-admin-key.txt
  ```

In short: **open the setup link, set everything up, then sign in with your
sign-in provider. The first person who signs in becomes the PoPosta admin.**

1. Open the setup link.
2. In your sign-in provider (Zitadel, Keycloak, Authentik, Google…), create
   an OpenID Connect app of type *Web* with the redirect address
   `https://mail.example.com/auth/callback`. Your own account there needs a
   verified email address.
3. In PoPosta, go to **Admin → System settings → Sign-in provider**, click
   **Change**, enter the issuer URL, client ID and client secret, and press
   **Save and test sign-in**.
4. Sign in at the provider with your own account. That makes you the
   PoPosta admin and switches the provider on for everyone. The setup admin
   hands over to you: the admin key and everything set up so far are now
   yours, and the setup link stops working.

Keep the setup link private until step 4: anyone who has it can sign in.
Restarting the container before then writes a new one.

Started with `OIDC_ISSUER`, `OIDC_CLIENT_ID` and `OIDC_CLIENT_SECRET`? Then
there is no setup link: set `POPOSTA_FIRST_ADMIN` to your email address and
you become the admin when you first sign in. Without it nobody does; run
`docker exec poposta poposta-server sign-in-link --email you@example.com`
to make yourself the admin.

You can also do the setting up with your AI assistant, before or after step 4:

**With an AI assistant (Claude Code, Codex, Hermes…).** Add PoPosta's MCP
server with the admin key. `docker logs poposta` shows the commands for
each assistant; for Claude Code, on your laptop:

```bash
claude mcp add --transport http poposta-admin https://mail.example.com/mcp --header "Authorization: Bearer ppb_…"
```

Then just ask: *"Set up PoPosta for example.com: tell me which DNS records to
publish, create support@ and info@, and invite anna@example.com to support@
as a User."*

Lost the admin key? `docker exec poposta poposta-server admin-key --email
you@example.com` makes a new one.

### If you lose admin access

When no admin can sign in any more (the admin left, their provider account
is gone, or the sign-in provider settings are broken), make a one-time
sign-in link on the server:

```bash
docker exec poposta poposta-server sign-in-link
```

The link works once, within 15 minutes, and signs you in as the setup admin,
with or without a working provider. Then fix the provider in
**Admin → System settings**, or give someone admin rights in
**Admin → People**. To make a specific person an admin and sign in as them:

```bash
docker exec poposta poposta-server sign-in-link --email you@example.com
```

When that person next signs in with the provider (with that verified email),
the account is linked to them. If the provider settings themselves are
broken, starting with `-e POPOSTA_AUTH_FROM_ENV=true` and `OIDC_*` uses
those values instead.

## 4. Publish your domain's mail records

Open **Admin → Mailboxes**: each domain lists the DNS records it needs, ready
to copy (or ask your assistant: *"Which DNS records do I need?"*). If your DNS
provider imports zone files (Cloudflare: DNS → Records → Import; Hostinger:
DNS / Nameservers → Import), **Download zone file** gets them all in one step.
Publish all of them:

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

The same list on the server, as a zone file ready to import: `docker exec
poposta poposta-server dns-records`.

Every mailbox has a **Server health** page that checks these records in
plain words, and `docker exec poposta poposta-server doctor` checks them
together with the rest of the server. When everything is green, send a test
mail to Gmail and back.

## 5. Create mailboxes and invite your team

In **Admin → Mailboxes**, create your shared mailboxes (support@, info@…)
and invite people by email with a role. Someone who hasn't used PoPosta yet
gets an invitation email from the mailbox: where PoPosta is, and that they
need an account at your sign-in provider with exactly that email address,
marked as verified. Create those accounts first: PoPosta has no passwords of
its own. The invitation waits 30 days for their first sign-in.

| Role | Can |
| --- | --- |
| Viewer | Read and search. |
| Drafter | Also write drafts for others to review. Can't send. |
| User | Also send, archive, label and assign. |
| Manager | Also manage the mailbox's people, bots and settings, and delete mail forever from Trash. |

People sign in with your sign-in provider. On a phone, open the address and
choose **Add to Home Screen**, then turn on notifications in the account
menu (iPhone and iPad need iOS 16.4 or newer).

### Bring mail over from Gmail

To move a Gmail or Google Workspace account into a PoPosta mailbox:

1. At [takeout.google.com](https://takeout.google.com), choose only **Mail**
   and export. You get one `.mbox` file (`All mail Including Spam and
   Trash.mbox`).
2. Copy it into the container (it needs that much free disk for a while):

   ```bash
   docker cp "All mail Including Spam and Trash.mbox" poposta:/tmp/gmail.mbox
   ```

3. See what would happen, without changing anything:

   ```bash
   docker exec poposta poposta-server import-mbox info@example.com /tmp/gmail.mbox --label "From Gmail" --dry-run
   ```

4. Import, then remove the copy:

   ```bash
   docker exec poposta poposta-server import-mbox info@example.com /tmp/gmail.mbox --label "From Gmail"
   ```

   ```bash
   docker exec poposta rm /tmp/gmail.mbox
   ```

Gmail labels become labels, and Inbox, Sent, Starred and Unread carry over;
everything else goes to Archive. Drafts and chats are skipped, and so are
Spam and Trash unless you add `--include-spam-and-trash`. `--label` puts one
more label on every imported message, so you can find (or remove) them all
later. Running it again skips messages already in the mailbox. While it
runs, the mail server's upload limit is lifted for PoPosta, and put back
when it ends.

Mail to an address you haven't set up bounces. To receive it anyway (say,
anything@example.com), pick a **Catch-all** mailbox on the domain's card.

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
docker pull ghcr.io/buzag/poposta:0.10
```

```bash
docker rm -f poposta
```

Then run the `docker run` command from step 2 again. Your data stays in the
volume. `docker exec poposta poposta-server --version` shows the running
version.

## Troubleshooting

Start with `docker exec poposta poposta-server doctor`: it checks the
database, mail server, ports, sign-in, HTTPS, DNS and blocklists, and says
what to do about each problem. More in
[troubleshoot.md](https://poposta.com/troubleshoot.md).

| Problem | Check |
| --- | --- |
| No HTTPS certificate | The A record points at this server and port 443 is reachable from the internet. `docker logs poposta` shows the certificate steps. To test without hitting Let's Encrypt's limits, add `-e POPOSTA_ACME_STAGING=true`. |
| No mail arrives | The MX record, and that port 25 is open in your firewall and at your provider. Server health shows what it sees. |
| Mail lands in spam or bounces | SPF, DKIM, DMARC and reverse DNS on Server health, and the spam blocklist checks there. Outgoing port 25 must be open at your provider. |
| People can't sign in | The redirect address `https://<your address>/auth/callback` is allowed in your provider, and **Save and test sign-in** passed. Invited people need a provider account with exactly the invited email, marked verified. |
| No admin can sign in | `docker exec poposta poposta-server sign-in-link`, see [If you lose admin access](#if-you-lose-admin-access). |
| Something else | `docker logs poposta`, and the audit log in Admin. Open an issue on GitHub with what you see. |

## Reference

### Settings

| Variable | Default | |
| --- | --- | --- |
| `POPOSTA_PUBLIC_URL` | `http://localhost:3000` | The address people open. With `https://`, PoPosta serves HTTPS on 443 with a Let's Encrypt certificate and cookies are secure-only. |
| `POPOSTA_WEB_ALLOW` | empty: public | Private web app: only these networks may use the web app, API and MCP, e.g. `vpn,192.168.1.0/24`. See [Private web app](#private-web-app). |
| `POPOSTA_TRUSTED_PROXIES` | | Reverse proxies whose `X-Forwarded-For` PoPosta believes (behind a proxy: for private mode and per-visitor request limits). |
| `POPOSTA_STATE_DIR` | `/data/poposta` | Where the setup link and the first admin key are written. |
| `POPOSTA_TLS` | `auto` | `off` when a reverse proxy handles HTTPS in front of port 3000. |
| `POPOSTA_ACME_EMAIL` | | Contact address for Let's Encrypt (certificate expiry warnings). |
| `POPOSTA_ACME_STAGING` | `false` | `true` for Let's Encrypt test certificates. |
| `POPOSTA_HTTPS_ADDR` | `0.0.0.0:443` | Where built-in HTTPS listens. |
| `POPOSTA_MAIL_HOSTNAME` | host of the public URL | Mail server name (SMTP greeting, TLS, MX). First start only. It may differ from the public URL's: both names then need an A record for this server, and the certificate covers both. |
| `POPOSTA_MAIL_DOMAIN` | the hostname without its first label | First mail domain (`mail.example.com` → `example.com`). First start only; add more domains in Admin. |
| `POPOSTA_EXTRA_CA_FILE` | | A PEM file with the root certificate of your own certificate authority, trusted besides the public ones for S3 backups and the sign-in provider. See [configure.md](https://poposta.com/configure.md#a-private-certificate-authority). |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | | Start with this sign-in provider instead of the setup link. |
| `POPOSTA_FIRST_ADMIN` | | With `OIDC_*`: the email address that becomes the admin on its first sign-in. |
| `POPOSTA_AUTH_FROM_ENV` | `false` | `true` uses `OIDC_*` even when the provider was set in the admin UI: the way back if those settings break. |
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
mail), `stalwart/config.json`, `acme/` (the HTTPS certificate) and
`poposta/` (the setup link and first admin key). Admin → Backup therefore holds everything,
mail included. Images set up before 0.1.0 keep the mail in RocksDB
(`/data/stalwart/db`) instead: back up their whole volume.

### Behind a reverse proxy

Set `-e POPOSTA_TLS=off`, publish `-p 127.0.0.1:3000:3000` instead of 443
(only the proxy may reach port 3000: it trusts the proxy's headers), and let
Caddy, Traefik or nginx handle HTTPS. The proxy must pass WebSockets
(`/api/v1/live`). SMTP (25) still goes straight to the container. Stalwart
then needs a certificate of its own for STARTTLS (`STALWART_ACME`, or one you
add); a self-signed one works between mail servers, but not with MTA-STS.

### Private web app

To let only your LAN or VPN (NetBird, Tailscale…) use the web app, API and
MCP, add `-e POPOSTA_WEB_ALLOW=` with the allowed networks: IP addresses,
ranges, and the shortcuts `vpn` (100.64.0.0/10, NetBird and Tailscale),
`lan` and `localhost`, separated by commas.

```bash
-e POPOSTA_WEB_ALLOW=vpn,192.168.1.0/24
```

Everyone else gets *Not available from this network*. Port 443 still has to
be open to the internet: Let's Encrypt checks it for the certificate, and
other mail servers read the MTA-STS policy there; those keep working, and
so does mail on port 25.

- Your users' devices must resolve `mail.example.com` to the server's VPN or
  LAN address (split DNS in the VPN, your LAN's DNS server, or a hosts
  entry), so that they arrive from an allowed network.
- Give exact ranges rather than `lan`: Docker passes IPv6 connections on
  from its own gateway address (often 172.17.0.1), and allowing that would
  let everyone in. PoPosta warns about it in the log and in `doctor`.
- Behind a reverse proxy, also list the proxy in `POPOSTA_TRUSTED_PROXIES`.

Details: [configure.md](https://poposta.com/configure.md#private-web-mode).

### Firewall

Only 25 and 443 need to be public, also with a private web app. Keep SSH and
port 8080 private. [deploy/firewall/](deploy/firewall/) has an nftables example
that opens only SMTP, HTTPS and WireGuard.

### Mail server details

- **Spam:** messages scoring above 5 go to Spam; marking spam in PoPosta
  moves it to the mail server's Junk folder.
- **MTA-STS** starts in `testing` mode. Switch it to `enforce` after a week
  of clean TLS reports (Server health → Reports).
- **DKIM keys** are rotated only with Stalwart's automatic DNS management;
  with DNS edited by hand they stay as they are.

### Command-line helpers

Health check, DNS records, a security review, newer releases, and a check
before installing (all read only; `--json` for scripts and AI agents):

```bash
docker exec poposta poposta-server doctor
```

```bash
docker exec poposta poposta-server dns-records
```

```bash
docker exec poposta poposta-server audit
```

```bash
docker exec poposta poposta-server upgrade-check
```

```bash
docker run --rm --network host ghcr.io/buzag/poposta:0.10 preflight --hostname mail.example.com --domain example.com
```

Admin keys, sign-in links and mailboxes (`create-mailbox` leaves an
existing mailbox as it is, so it is safe to repeat):

```bash
docker exec poposta poposta-server admin-key --email you@example.com --name "My laptop" --expires-days 90
```

```bash
docker exec poposta poposta-server sign-in-link --email you@example.com
```

```bash
docker exec poposta poposta-server create-mailbox info@example.com --name "Example" --manager you@example.com
```

Mail from Gmail (Google Takeout's `.mbox`; see
[Bring mail over from Gmail](#bring-mail-over-from-gmail)):

```bash
docker exec poposta poposta-server import-mbox info@example.com /tmp/gmail.mbox --dry-run
```

### Without Docker

Each [release](https://github.com/buzag/poposta/releases) has a tarball with
the binary, a systemd unit and its own
[install notes](deploy/release/INSTALL.md), for running PoPosta next to your
own Postgres and Stalwart.
