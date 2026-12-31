# PoPosta security

How PoPosta is exposed, how people and bots sign in, where secrets live, and
how to audit an installation. For AI agents and admins. PoPosta 0.10. Index:
[llms.txt](https://poposta.com/llms.txt).

## What is reachable

| Port | Who must reach it | What |
| --- | --- | --- |
| 25/tcp | The internet | Incoming mail (SMTP, with STARTTLS). |
| 443/tcp | The internet (also in private mode) | Web app, API and MCP over HTTPS; Let's Encrypt's check; the MTA-STS policy. |
| 3000/tcp | Nobody outside (a reverse proxy at most) | Plain HTTP; with built-in HTTPS it only redirects. |
| 8080 and the rest of Stalwart's ports | Nobody | The mail server's internal management API. Never publish it. |

The image publishes nothing by itself: `-p 443:443 -p 25:25` is all it needs.
IMAP and POP stay closed: people read mail in the web app.

**Private web mode** (`POPOSTA_WEB_ALLOW`) limits the web app, API and MCP
to chosen networks (LAN, NetBird, Tailscale) while port 443 stays open for
Let's Encrypt and MTA-STS: everyone else gets a 403 before any of the app
runs. Details and pitfalls (Docker's IPv6 gateway, routers that rewrite
addresses, reverse proxies): [configure.md](https://poposta.com/configure.md#private-web-mode).

## Sign-in

- **People** sign in with your OpenID Connect provider (Zitadel, Keycloak,
  Authentik, Google…). PoPosta stores no passwords. The provider must mark
  the email as verified, or the sign-in is refused. Being able to sign in at
  the provider is not enough: a new person needs an invitation (a mailbox
  invite or an admin's), otherwise the sign-in is refused and logged
  (`auth.login_refused`). Each sign-in is tied to the browser that started it.
- **The first admin.** A fresh install is in *setup mode*: the setup link
  signs in a temporary setup admin. The first person who signs in with the
  provider becomes the admin and takes over; the setup link then stops
  working, and every session made with it ends. Until then, anyone with the
  link is admin: keep it private. With the provider set by `OIDC_*` there
  is no setup link; only the address in `POPOSTA_FIRST_ADMIN` becomes admin.
- **Bots** (assistants, scripts) use API keys (`ppb_…`) with a role per
  mailbox, or admin scopes. Keys are stored hashed; a key is shown once.
- **Recovery** needs the server: `poposta-server sign-in-link` makes a
  one-time link valid for 15 minutes. Shell access to the server is
  therefore admin access.
- Sessions: the cookie is `HttpOnly`, `SameSite=Lax`, and `Secure` with an
  https public URL; only its hash is stored. When the provider ends a session, PoPosta notices on the next
  token refresh.

## Limits and browser protection

PoPosta has its own fail2ban, per visitor address. Behind a reverse proxy,
set `POPOSTA_TRUSTED_PROXIES` so it sees the real address; without it every
visitor seems to come from the proxy and they share one budget (the log
says so once). An `X-Forwarded-For` header from anyone else is ignored.

- **Wrong keys and links:** 10 wrong API keys, sign-in links or setup links
  within 15 minutes block the address for 15 minutes (HTTP 429): requests
  that present a key or a link are refused, people already signed in from
  that address keep working. The log says `blocked an address` with the
  address. A restart clears the blocks.
- **Request budget:** 600 requests at once, then 20 a second; the sign-in
  pages 20 at once, then one every 10 seconds. People don't reach these,
  floods do. Requests from the server itself are not limited.

Every page carries a Content-Security-Policy: scripts only from PoPosta
itself, and inline scripts only if they carry a nonce that is new for
every page, so HTML that ever slipped into a page could not run as script.
It also sends `X-Frame-Options` and `frame-ancestors` (no framing by other
sites), `nosniff`, `Referrer-Policy: no-referrer` (links in mail don't
reveal PoPosta URLs) and, with an https public URL, HSTS for a year. Mail
HTML is shown in a sandboxed frame without scripts, with its own stricter
policy.

The mail ports are guarded by Stalwart's own automatic ban
(`security.scan-ban`, `security.ip-blocked` in its log).

## Secrets

| Secret | Where | Notes |
| --- | --- | --- |
| Internal passwords (Postgres, Stalwart service account, URL signing) | `/data/secrets.env`, root only | Generated on first start. Keep a copy off the server: a restore needs them. |
| Stalwart admin | `/data/stalwart-admin.env`, root only | |
| Setup link | `/data/poposta/setup-link.txt`, root only | Only in setup mode; removed when setup ends. |
| First admin key | `/data/poposta/first-admin-key.txt`, root only | Written once. Store it, then delete the file. |
| Sign-in provider secret, S3 keys, push key | In the `poposta` database | Never sent back to the browser once saved. |
| Certificates | `/data/acme` | Renewed automatically. |

The log contains no passwords or keys; it says where the setup link and the
first admin key are. Commands that create a secret on purpose
(`admin-key`, `sign-in-link`) print it to their own output only.

**For AI agents:** never display these values or ask people to paste them
into a conversation. Read them into commands by reference (`$(…)`, files,
environment variables) and let people read them on the server themselves.

## Mail security

- Outgoing mail is DKIM-signed (RSA and Ed25519); SPF and DMARC records come
  from `poposta-server dns-records`.
- MTA-STS and TLS reporting are supported (optional records); the policy
  starts in `testing` mode.
- Incoming DMARC and TLS reports are read and summarised in Server health.
- Spam filtering is done by Stalwart; scores above 5 go to Spam.
- HTML mail is cleaned on the server and shown in a sandboxed frame without
  scripts; remote images are blocked until the reader asks for them, and
  then load through PoPosta's proxy.

## Audit an installation

```bash
docker exec poposta poposta-server audit --json
```

```bash
docker exec poposta poposta-server doctor --json
```

`audit` reviews admins (and who hasn't signed in for 90 days), bots and
their keys (full admin keys without an expiry are a warning), secret files
left in `/data/poposta`, failed sign-ins, web access, backups and whether a
newer release is out. It names people and bots, never keys. Exit code 0 ok,
1 warnings, 2 problems. Then check what only you can, and report each item:

1. `audit` and `doctor`: exit code 0, or every warning explained.
2. From outside: only 25 and 443 answer (`nmap -Pn -p- mail.example.com`
   if the user agrees to a scan of their own server). 8080 must not.
3. Private mode, if used: a request from outside gets `403` on `/` and
   `/mcp`.
4. Every admin and bot `audit` lists is still needed (**Admin → Users**,
   **Admin → Bots and API keys**).
5. A restore was tested ([backup.md](https://poposta.com/backup.md)).
6. The audit log (`audit_log`, or **Admin → Audit log**) shows nothing
   unexpected.

## Reporting a vulnerability

Please report it privately through GitHub's security advisories for
[buzag/poposta](https://github.com/buzag/poposta/security/advisories/new),
not in a public issue.
