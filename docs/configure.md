# Configure PoPosta

For AI agents and admins: settings, domains, mailboxes, people, bots,
private web mode and reverse proxies. PoPosta 0.10. Index:
[llms.txt](https://poposta.com/llms.txt).

There are two ways to manage a running PoPosta. Prefer the first:

1. **The admin MCP server** (or the same API over HTTP) with an admin key:
   domains, mailboxes, people, bots, sign-in, health. No shell needed.
2. **The shell**: `docker exec poposta poposta-server …` for the few things
   that need the server itself, and the container's settings (environment
   variables, applied by recreating the container).

## The admin MCP server

Address: `https://<server>/mcp`, header `Authorization: Bearer <admin key>`.
The first admin key is in `/data/poposta/first-admin-key.txt` on a fresh
install; `docker exec poposta poposta-server admin-key --email
<admin email>` makes another. Never print the key: pass it to the client by
reference, for example:

```bash
claude mcp add --transport http poposta-admin https://mail.example.com/mcp \
  --header "Authorization: Bearer $(cat ~/.config/poposta/admin-key)"
```

`tools/list` shows what the key may do. With a full admin key:

| Tool | Does |
| --- | --- |
| `server_info`, `server_health` | Version, settings summary, health checks (the same as `doctor`, from the last background run). |
| `list_domains`, `add_domain`, `delete_domain` | Mail domains. `add_domain` returns the DNS records to publish. |
| `list_all_mailboxes`, `create_mailbox`, `update_mailbox`, `delete_mailbox` | Shared mailboxes (support@, info@…). |
| `add_alias`, `remove_alias` | More addresses for a mailbox. |
| `add_members`, `set_member_role`, `remove` | People and their role in a mailbox. Someone new gets an invitation email. |
| `list_users`, `set_admin` | People who have signed in, and admin rights. |
| `create_bot`, `list_bots`, `update_bot`, `new_bot_key`, `delete_bot` | Bots: API and MCP keys for assistants and scripts, with a role per mailbox. |
| `sign_in_settings`, `set_sign_in_provider`, `browser_sign_in_link` | The OpenID Connect provider. |
| `audit_log` | Who changed what. |

A bot with a role in mailboxes also gets the mailbox tools there:
conversations, search, contacts, shared drafts and templates (`list_templates`,
`get_template`, `create_template`, `update_template`, `delete_template`,
`apply_template` to start a draft or reply from one).

The full API is documented on the server itself: `https://<server>/api/docs`.

Roles in a mailbox: **Viewer** (read), **Drafter** (also drafts, can't send),
**User** (also sends, archives, assigns), **Manager** (also manages the
mailbox's people, bots and settings). People need an account at the sign-in
provider with exactly the invited email address, marked verified.

## Command-line helpers

Run inside the container. All are safe to repeat.

| Command | Does |
| --- | --- |
| `poposta-server doctor [--no-dns] [--json]` | Health of the installation, checked now. Exit 0 ok, 1 warnings, 2 problems. Read only. |
| `poposta-server dns-records [--domain d] [--json]` | DNS records each mail domain needs. Read only. |
| `poposta-server audit [--json]` | Security review: admins, bots and their keys, secrets left on disk, failed sign-ins, web access, backups, version. Names people and bots, never keys. Read only. |
| `poposta-server upgrade-check [--json]` | Newer releases (asks GitHub), which release notes to read, how to upgrade. Exit 1 when a new minor version is out. Read only. |
| `poposta-server preflight [--hostname h] [--domain d] [--json]` | Is a machine ready for PoPosta. Run it with `docker run --rm --network host ghcr.io/buzag/poposta:0.10 preflight …` before installing. Read only. |
| `poposta-server create-mailbox <address> [--name "Name"] [--manager <email>]` | Creates a shared mailbox; if it exists, leaves it as it is (and still adds the manager). |
| `poposta-server import-mbox <address> <file.mbox> [--label "Name"] [--include-spam-and-trash] [--dry-run]` | Imports an mbox file, such as Gmail's export from Google Takeout, into a mailbox: Gmail labels become labels; Inbox, Sent, Starred and Unread carry over; the rest goes to Archive. Skips drafts, chats, and Spam and Trash unless asked, and messages already there (same Message-ID). Lifts Stalwart's upload limit for PoPosta's service account while it runs and puts it back after. `--dry-run` only counts. The file must be inside the container (`docker cp`). |
| `poposta-server admin-key --email <admin> [--name n] [--expires-days n]` | A new admin key. **Prints the key.** |
| `poposta-server sign-in-link [--email <email>]` | One-time browser sign-in link (15 minutes) when no admin can sign in. **Prints a secret.** |
| `poposta-server --version` | The running version. |
| `poposta-server --help` | Lists the commands. An unknown command is refused (exit 64). |

Example: `docker exec poposta poposta-server doctor --json`.

## Settings (environment variables)

Set with `-e` on `docker run`. To change one: `docker rm -f poposta` and run
the same `docker run` command with the change. The data stays in the volume.

| Variable | Default | |
| --- | --- | --- |
| `POPOSTA_PUBLIC_URL` | `http://localhost:3000` | The address people open. With `https://`, PoPosta serves HTTPS on 443 with a Let's Encrypt certificate. |
| `POPOSTA_WEB_ALLOW` | empty: public | Private web mode: the networks that may use the web app, API and MCP. See below. |
| `POPOSTA_TRUSTED_PROXIES` | empty | Reverse proxies whose `X-Forwarded-For` header PoPosta believes. Needed behind a proxy: for private mode, and so the request limits count each visitor on their own. |
| `POPOSTA_TLS` | `auto` | `off` when a reverse proxy handles HTTPS in front of port 3000. |
| `POPOSTA_ACME_EMAIL` | | Contact address for Let's Encrypt. |
| `POPOSTA_ACME_STAGING` | `false` | `true` for Let's Encrypt test certificates. |
| `POPOSTA_HTTPS_ADDR` | `0.0.0.0:443` | Where built-in HTTPS listens. |
| `POPOSTA_MAIL_HOSTNAME`, `POPOSTA_MAIL_DOMAIN` | from the public URL | Mail server name and first mail domain. First start only. See [Another name for the web app](#another-name-for-the-web-app). |
| `POPOSTA_EXTRA_CA_FILE` | | A PEM file with the root certificate of your own certificate authority. See [A private certificate authority](#a-private-certificate-authority). |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | | Start with this sign-in provider instead of setup mode. |
| `POPOSTA_FIRST_ADMIN` | | With `OIDC_*`: the email address that becomes the admin on its first sign-in (there is no setup link then). |
| `POPOSTA_AUTH_FROM_ENV` | `false` | `true` uses `OIDC_*` even when the provider was set in the admin UI: the way back if those settings break. |
| `POPOSTA_STATE_DIR` | `/data/poposta` in the image | Where the setup link and first admin key are written (root only). |
| `DATABASE_URL`, `STALWART_URL` | bundled | Use your own Postgres or Stalwart. |

The complete list is in
[INSTALL.md, Reference](https://github.com/buzag/poposta/blob/main/INSTALL.md#reference).
Never pass secrets on a command line you display; put them in an env file
(`--env-file`, mode 600) instead.

## Private web mode

```bash
-e POPOSTA_WEB_ALLOW=vpn,192.168.1.0/24
```

The web app, API and MCP answer only to these networks; everyone else gets
*403 Not available from this network*. Mail (port 25) is unaffected, and so
are the two things the internet must reach on port 443: Let's Encrypt (it
checks during the TLS handshake, before any request) and
`/.well-known/mta-sts.txt`; `/healthz` stays reachable too.

Entries: IP addresses, CIDR ranges, and the aliases `vpn` (100.64.0.0/10 and
fd7a:115c:a1e0::/48, used by NetBird and Tailscale), `lan` (10.0.0.0/8,
172.16.0.0/12, 192.168.0.0/16, fc00::/7) and `localhost`.

- **Use exact ranges.** With `-p 443:443`, Docker hands IPv6 connections over
  from its gateway (often 172.17.0.1), so an allowlist containing the
  gateway (as `lan` does) would let IPv6 visitors from anywhere in. PoPosta
  logs a warning at start and `doctor` fails when the allowlist covers the
  container's gateway. The same goes for a router that rewrites the source
  address of forwarded connections to its own LAN address: don't allow that
  address.
- **Name resolution for the allowed users.** They must reach the server's
  public name over the VPN or LAN, so their DNS must resolve
  `mail.example.com` to the server's VPN or LAN address (split DNS in the VPN,
  a local DNS server or a hosts entry). Over the public address they are
  refused. `doctor` asks the domain's own nameservers about the server's
  addresses, so split DNS on the server itself doesn't confuse it.
- **Phones.** Notifications on phones come through the browser vendors' push
  services and still work; opening the app needs the VPN.
- `doctor` shows the mode under *Sign-in and access*.

Check from outside the allowed networks:

```bash
curl -s -o /dev/null -w '%{http_code}\n' https://mail.example.com/
```

Expect `403` from outside, `200` from inside.

## Another name for the web app

People can open PoPosta at `https://inbox.example.com` while the mail server
stays `mail.example.com`. On a new server, set
`POPOSTA_PUBLIC_URL=https://inbox.example.com` and
`POPOSTA_MAIL_HOSTNAME=mail.example.com` at the first start. On a running one,
only change `POPOSTA_PUBLIC_URL`: the mail server keeps its name, and MX and
reverse DNS stay as they are.

1. Publish an A record for the new name with the server's public address. The
   mail server's name keeps its own.
2. At the sign-in provider, allow `https://inbox.example.com/auth/callback`
   too.
3. Start the container with the new public URL. The certificate then covers
   both names, so mail keeps arriving encrypted with a trusted certificate.
   Both names must resolve to the same address on the server itself (mind
   split DNS); otherwise the log says that the mail server's name was left out.
4. People sign in again at the new address. Installed apps, notifications, and
   the address in bots and MCP clients have to be set up again. On a phone,
   delete the old app from the home screen, open the new address in the browser
   and choose **Add to Home Screen** again: the old app stays tied to the old
   address, so signing in there opens the new one in a browser window on top.

## A private certificate authority

PoPosta trusts the public certificate authorities (CAs). An S3 server or a
sign-in provider on a LAN or VPN often has a certificate from an internal CA:
give PoPosta that CA's root certificate, in addition to the public ones. Add
to the `docker run` command:

```bash
-v /etc/poposta/ca.crt:/etc/poposta/ca.crt:ro -e POPOSTA_EXTRA_CA_FILE=/etc/poposta/ca.crt
```

- The file is PEM, with one or more certificates and nothing else (no private
  key), readable by every user: `chmod 644`.
- It is read at start: `docker restart poposta` after changing it.
- If it is set but missing or unusable, PoPosta says why in the log and does
  not start.
- `doctor` shows whether it is loaded and when it expires.
- It is used for S3 backups (also `restore-mail-files`) and the sign-in
  provider, nothing else. There is no setting to skip the certificate check.

## Behind a reverse proxy

Set `-e POPOSTA_TLS=off`, publish `-p 127.0.0.1:3000:3000` (or the proxy's
network) instead of 443, and let Caddy, Traefik or nginx handle HTTPS. The
proxy must pass WebSockets (`/api/v1/live`) and set `X-Forwarded-For`. SMTP
(25) still goes straight to the container. Stalwart then needs a certificate
of its own for STARTTLS (`STALWART_ACME`, or one you add).

For private mode behind a proxy, every request comes from the proxy, so list
the proxy (not the users) as trusted and the users' networks as allowed:

```bash
-e POPOSTA_TRUSTED_PROXIES=172.17.0.1 -e POPOSTA_WEB_ALLOW=vpn
```

Trusting Docker's gateway (`172.17.0.1`) is safe only while port 3000 is
published on `127.0.0.1` and nothing else is published: Docker hands every
other forwarded connection (IPv6 included) over from that same address, and
whoever reaches it can then claim any address in `X-Forwarded-For`. Better:
put the proxy and PoPosta on their own Docker network and trust the proxy
container's address.

PoPosta then takes the visitor's address from `X-Forwarded-For` (the last
address that isn't a trusted proxy). Without `POPOSTA_TRUSTED_PROXIES` the
header is ignored, so nobody can fake their way in by sending it.

## Mail domains

Add a domain with the `add_domain` tool or in **Admin → Mailboxes**, then
publish its records (`poposta-server dns-records --domain example.org`).
PoPosta receives all mail for every domain it serves. The mail server name
(`mail.example.com`) stays the same for all domains.

Mail to an address that is neither a mailbox nor an alias bounces. To catch
it instead, choose a **Catch-all** mailbox on the domain's card in **Admin →
Mailboxes** (or use the `set_catch_all` tool): mail to any other
`<anything>@example.com` lands there. Expect more spam, since senders guess
addresses. Deleting that mailbox turns the catch-all off.

MTA-STS starts in `testing` mode. After a week of clean TLS reports (Server
health → Reports) switch it to `enforce`.

## Backups

Set up in the web app: **Admin → Backup** (S3-compatible storage). See
[backup.md](https://poposta.com/backup.md).
