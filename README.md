# PoPosta

**Shared inboxes for small teams, self-hosted.** Every mailbox in PoPosta is a
group inbox: support@, hello@, billing@. Nobody has a personal mailbox. The
team reads, replies and organizes together, sees who is looking at what, and
hands drafts to each other. Bots and AI assistants can join a mailbox with
their own key.

Start it with one `docker run`, then set up everything (domains, mailboxes,
people, bots) by talking to your AI assistant over MCP.

Project page: <https://buzag.github.io/poposta/>

> Status: in active development. It runs well in the dev setup below and as
> a single Docker container, but it hasn't been used in production yet.

## Why

Shared mail usually means one password passed around, or forwarding rules into
personal inboxes. PoPosta keeps one copy of the mail and gives each person
their own read state, role and history on top of it:

- **Gmail habits:** archive, labels, stars, search operators, undo, and an
  "after archiving" choice: next conversation or back to the list.
- **Your layout:** side menu or top tabs, full-page reading or a reading pane
  (list left, conversation right), light or dark.
- **Address book per mailbox:** people you write to are added automatically
  and suggested as you type in To, Cc and Bcc.
- **Rich mail:** formatting, attachments and images pasted straight into the
  text (sent as inline images, not links).
- **Team awareness:** live presence ("Judit is replying"), shared drafts with
  one editor at a time and **Take over**, warnings when someone else just
  replied.
- **Clear permissions:** Viewer, Drafter, User and Manager per mailbox.
- **Bots:** an API key per bot, scoped to one mailbox, plus an MCP server so
  Claude, Codex, Hermes or other assistants can read and draft replies.
- **Run it from your assistant:** an admin key gives an AI assistant the admin
  tools: add domains and get their DNS records, create mailboxes, invite
  people, hand out bot keys.

## Features

| Area | What you get |
| --- | --- |
| Mail engine | [Stalwart](https://stalw.art) 1.2 on Postgres does SMTP and storage. Group inboxes only; one service account reaches every inbox through one JMAP session. |
| Sign-in | Standard OIDC (code flow + PKCE) with any provider (Zitadel, Dex, Keycloak, …). Settings are edited and tested from the admin UI; IdP refresh every 15 minutes ends sessions of disabled users. |
| Roles | Viewer, Drafter, User and Manager per mailbox, plus a global PoPosta admin flag. One permission check behind every API path. |
| Read state | Per person: read rows, "mark all read" watermark, unread exceptions. |
| Gmail behaviour | Labels, shared Inbox / Archive / Trash / Spam, archive for everyone, replies bring a thread back to the Inbox, Starred, Assigned to me, All mail. |
| Plus addresses | `inbox+label@` applies a label (or creates it, capped at 200, when a Manager allows it). |
| Compose | Rich text with attachments, reply-all by default, From limited to the mailbox's addresses, per-mailbox and personal signatures with `{{name}}` / `{{email}}` / `{{inbox}}`, Send and Send & archive, 6-second server-side undo. |
| Live | One WebSocket per tab; Postgres LISTEN/NOTIFY fan-out across replicas; presence (viewing / replying / typing); a "N new conversations" pill. |
| Shared drafts | Live read-only preview for the team, one editor at a time with **Take over**, mirrored to Stalwart's Drafts folder. |
| Search | Gmail operators (`from:`, `to:`, `subject:`, `has:attachment`, `in:`, `label:`, `is:unread`, `is:starred`, `before:`, `after:`) translated to JMAP queries. |
| Bots and API | Bots belong to one mailbox and use one key (`Authorization: Bearer ppb_…`). The key and its expiry are made together and shown once, with copy-paste setup for Claude Code, Codex and Hermes and a prompt for the assistant. JSON API at `/api/v1`, MCP server at `/mcp`, docs at `/api/docs`. |
| Admin over MCP | Admin keys (`ppa_…`) act as a PoPosta admin: 24 admin tools for domains and DNS records, mailboxes, aliases, members, bots, sign-in provider and audit log. The first key is printed on first start. |
| Safety | HTML cleaned with ammonia and shown in a sandboxed iframe with a no-script CSP; remote images blocked until asked, then fetched through a signed proxy. Bot and admin keys stored as hashes. Append-only audit log, including every sign-in and sign-out. |
| Admin | Mailboxes grouped by domain, aliases, icons, invites and roles, bots, sign-in settings, sessions, audit log. Deleting a mailbox can keep its mail on the mail server. A reconciler repairs Stalwart drift every 5 minutes. |
| Look | Light and dark themes, works on phones. |

## Quick start: one container, set up from your assistant

```bash
docker build -t poposta .
```

```bash
docker run -d --name poposta --restart unless-stopped -p 3000:3000 -p 25:25 -v poposta:/data -e POPOSTA_PUBLIC_URL=https://mail.example.com -e POPOSTA_FIRST_ADMIN=you@example.com poposta
```

```bash
docker logs poposta
```

On first start the log shows an **admin key** (`ppa_…`, shown only once) with
ready-to-paste commands for your AI assistant:

```bash
claude mcp add --transport http poposta-admin https://mail.example.com/mcp --header "Authorization: Bearer ppa_…"
```

Then ask your assistant, for example: *"Set up PoPosta for example.com: add
the domain and tell me which DNS records to publish, create support@ and
info@, add anna@example.com as a User to support@, and create a Drafter bot
for support@ that I can give to Anna's Claude."* It works through the admin
tools below; `create_bot` returns the bot's key with setup commands for
Claude Code, Codex and Hermes, ready to hand over.

Lost the key? `docker exec poposta poposta-server admin-key` prints a new one.

## Roles

| Role | Can |
| --- | --- |
| Viewer | Read and search the mailbox, with their own read/unread state. |
| Drafter | Everything a Viewer can, plus write, edit and discard shared drafts. Can't send: a User reviews and sends. |
| User | Everything a Drafter can, plus send, label, archive, star, trash, spam and assign. |
| Manager | Everything a User can, plus manage the mailbox's people, bots and settings. |
| Bot | Viewer, Drafter or User in exactly one mailbox, through its API key. Never a Manager. |
| PoPosta admin | Creates mailboxes, domains and aliases, manages everyone, sees system settings and the audit log. Reads mail only where they are a member. |

## MCP: bots and admins

The MCP server is at `/mcp` (Streamable HTTP, stateless, JSON responses). Two
kinds of key work there:

| Key | Gets | Made by |
| --- | --- | --- |
| Bot key `ppb_…` | The mailbox tools, in the bot's one mailbox, limited by its role (Viewer, Drafter or User) | `create_bot` / `new_bot_key`, or a mailbox's admin page (**Add bot**) |
| Admin key `ppa_…` | The mailbox tools in the mailboxes its admin belongs to, plus the admin tools | First start (printed in the log), `manage_admin_key`, or `poposta-server admin-key` |

**Mailbox tools:** `list_mailboxes`, `list_threads`, `search_threads`,
`find_contacts`, `get_thread`, `create_draft`, `update_draft`, `delete_draft`, `send_draft`,
`update_thread`.

**Admin tools:** `server_info` (what is set up and what is missing),
`list_domains`, `add_domain`, `delete_domain`, `list_all_mailboxes`,
`create_mailbox`, `update_mailbox`, `delete_mailbox` (asks for the address
again; can keep the mail on the server), `add_alias`, `remove_alias`,
`add_members`, `set_member_role`, `list_users`, `set_admin`, `create_bot`,
`list_bots`, `new_bot_key`, `delete_bot`, `sign_in_settings`,
`set_sign_in_provider`, `browser_sign_in_link`, `audit_log`,
`list_admin_keys`, `manage_admin_key`.

Every call goes through the same permission checks and audit log as the web
app. An admin key stops working when its owner loses admin rights.

### Giving a bot to someone

`create_bot` (or **Add bot** on the mailbox's admin page) returns the key once,
with the setup for each client. For a bot on `support@` (`poposta-support`):

```bash
claude mcp add --transport http poposta-support https://mail.example.com/mcp --header "Authorization: Bearer ppb_…"
```

```bash
export POPOSTA_SUPPORT_KEY=ppb_…
```

```bash
codex mcp add poposta-support --url https://mail.example.com/mcp --bearer-token-env-var POPOSTA_SUPPORT_KEY
```

Hermes Agent, in `~/.hermes/config.yaml` (then `/reload-mcp`):

```yaml
mcp_servers:
  poposta-support:
    url: "https://mail.example.com/mcp"
    headers:
      Authorization: "Bearer ppb_…"
```

It also returns a prompt for the assistant that explains the bot's role and
rules (a Drafter puts every reply in a shared draft for the team to send).
A new key replaces the old one at once.

### Sign-in for people

People use the web app through any OIDC provider (Zitadel, Keycloak,
Authentik, Google, …). `set_sign_in_provider` saves the provider's settings
and returns a one-time test link; the settings become active after one
successful test sign-in by a PoPosta admin. `browser_sign_in_link` signs the
admin in to the web app without a provider, for example to look around before
one is set up.

## Layout

```
crates/
  api-types/   request/response types shared by server and clients
  core/        search parsing, reply recipients, plus-address details, signatures
  stalwart/    JMAP + management client, EventSource push
  server/      Axum: /api/v1, /api/v1/live, /mcp (bot and admin tools), OIDC, sync, sender, reconciler
  web/         Leptos app (server-rendered, then hydrated as WASM)
deploy/dev/      Docker Compose for Postgres, Stalwart, Dex, Mailpit; builder image
deploy/docker/   entrypoint of the all-in-one image (Dockerfile at the top level)
deploy/firewall/ nftables example for a public server: only SMTP is public
docs/          the project page (GitHub Pages)
```

## Install with Docker

One container runs PoPosta with its own Postgres and Stalwart and sets them up
on first start. Build the image, then start it:

```bash
docker build -t poposta .
```

```bash
docker run -d --name poposta --restart unless-stopped -p 3000:3000 -p 25:25 -v poposta:/data -e POPOSTA_PUBLIC_URL=https://mail.example.com -e POPOSTA_FIRST_ADMIN=you@example.com poposta
```

Then run `docker logs poposta`. It prints:

- an **admin key** for `POPOSTA_FIRST_ADMIN` with MCP setup commands (once,
  on the very first start): set everything up from your assistant, see
  [Quick start](#quick-start-one-container-set-up-from-your-assistant);
- a one-time **setup link** (while no sign-in provider is active): open it to
  sign in as `POPOSTA_FIRST_ADMIN`, enter your OIDC provider under Admin →
  System settings and use **Save and test sign-in**.

Either way, create mailboxes, invite people, and publish the DNS records
listed for each domain (`list_domains`, or Admin → Mailboxes).

Command-line helpers inside the container:

```bash
docker exec poposta poposta-server admin-key --name "My laptop" --expires-days 90
```

```bash
docker exec poposta poposta-server create-mailbox info@example.com --name "Example" --manager you@example.com
```

| Variable | Default | |
| --- | --- | --- |
| `POPOSTA_PUBLIC_URL` | `http://localhost:3000` | The address people open. With `https://`, cookies are secure-only; put your reverse proxy (Caddy, Traefik, nginx) in front of port 3000. |
| `POPOSTA_FIRST_ADMIN` | | Email of the first PoPosta admin. Required unless `OIDC_*` is set. |
| `POPOSTA_MAIL_HOSTNAME` | host of the public URL | Mail server name (SMTP greeting, TLS). First start only. |
| `POPOSTA_MAIL_DOMAIN` | the hostname without its first label | First mail domain (`mail.example.com` → `example.com`). First start only; add more domains in Admin. |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | | Start with this provider instead of the setup link. |
| `STALWART_ACME` | `false` | `true` asks Let's Encrypt for a certificate for the mail hostname (also publish `-p 443:443`). |
| `DATABASE_URL` | bundled Postgres | Use your own Postgres instead. |
| `STALWART_URL` | bundled Stalwart | Use your own Stalwart 1.2 instead; then also set `STALWART_ADMIN_USER`, `STALWART_ADMIN_SECRET`, `STALWART_SERVICE_USER` and `STALWART_SERVICE_SECRET`. |

- **Ports:** 3000 is the web app and API, 25 is incoming mail. Nobody reads
  mail over IMAP, so 143/993 stay closed. Don't publish Stalwart's 8080: it is
  the internal management API.
- **Data:** everything lives in the `/data` volume: `secrets.env` (generated
  internal passwords), `postgres/` and `stalwart/`. Back up the whole volume
  with the container stopped.
- **Mail delivery:** Stalwart sends directly to the recipients' servers over
  port 25, which some hosting providers block for outgoing traffic. Point the
  domain's MX at the mail hostname and publish SPF, DKIM and DMARC before you
  send.

### On a public server

- **DNS:** an A record for the mail hostname (e.g. `mail.example.com`) and a
  matching reverse DNS (PTR) entry at your hosting provider; then MX, SPF,
  DKIM and DMARC from `add_domain` / `list_domains`. Gmail checks the RSA
  DKIM key (it ignores Ed25519), so publish both.
- **Firewall:** only port 25 needs to be public. Keep the web app, MCP and
  SSH on a private network or VPN, or behind a reverse proxy with HTTPS.
  `deploy/firewall/` has an nftables example that opens only SMTP and
  WireGuard on the public interface (adjust `eth0` and the VPN port).
- **TLS:** without `STALWART_ACME`, Stalwart needs a certificate for STARTTLS;
  even a self-signed one works between mail servers (they encrypt without
  checking it).
- **Spam:** Stalwart's default spam threshold is 5; messages scoring higher
  go to Spam, and marking spam in PoPosta moves it to Stalwart's Junk folder.
- **DKIM rotation** happens only with Stalwart's automatic DNS management. With
  DNS edited by hand, the keys stay as they are.

## Dev environment

Everything builds and runs in Docker on a Linux VM (here a Flatcar VM called
`poposta.netbird.local`); nothing needs to be installed on your laptop.

```bash
ssh core@poposta.netbird.local
cd ~/poposta/deploy/dev
docker compose up -d                       # postgres, stalwart, dex, mailpit
cp poposta.example.env poposta.env         # then fill in the secrets
./run.sh seed                              # mailboxes, labels, invites, sample mail
./run.sh                                   # build + serve on :3000
./run.sh release                           # optimized build for an instance people use
```

Open http://poposta.netbird.local:3000 and sign in through Dex as one of the
dev users (password `poposta`): `admin@example.com` (PoPosta admin, Manager
everywhere), `judit@example.com` and `szabi@example.com` (Users in every
mailbox; use two browsers to try presence and shared drafts),
`sophie@studionorth.test` (User), `jamie@studionorth.test` (User / Viewer),
`taylor@studionorth.test` (Viewer).

Any other OIDC provider works too: set its issuer, client id and secret in
Admin → System settings and use **Test sign-in**.

Stalwart is configured through its bootstrap API (Postgres data store, domain
`studionorth.test`). Its admin credential lives only in `poposta.env` on the VM.

### Mail in dev: Mailpit plays the outside world

Test domains never reach real mail servers.

- **Outgoing:** Stalwart routes recipients on test domains (`.test`,
  `.invalid`, `.example`, `example.com`) to Mailpit. See what PoPosta sent at
  http://poposta.netbird.local:8025. All other recipients go out over MX (see
  below).
- **Incoming:** `deploy/dev/send-test-mail.sh` delivers a message over SMTP
  port 25 as an outside sender (curl only). Set `FROM=` and `IN_REPLY_TO=` to
  make it a reply in an existing thread, or use a plus address such as
  `hello+finance@studionorth.test` to try auto-labels.
- **Reply from Mailpit:** open a captured message and use **Release** to
  deliver it into a mailbox (only `@studionorth.test` recipients).

Stalwart applies routing/SMTP changes only after `docker compose restart stalwart`.
Dev-only Stalwart settings: EHLO FQDN check skipped for loopback (Mailpit),
outbound route `mailpit` for test domains (everything else goes out over MX).

## Tests

```bash
./deploy/dev/cargo.sh cargo test --workspace --exclude poposta-web
```

## Not yet

A published image (it is built locally for now), HTTPS inside the container,
mobile apps, push notifications, webhooks, sharing one socket between tabs.

## License

Copyright 2026 buzag.

PoPosta is free software under the
[GNU Affero General Public License v3.0 only](LICENSE) (`AGPL-3.0-only`).
You can use, change and self-host it, also commercially. If you run a changed
version as a service for others, you must offer them its source code.

`crates/api-types` (the request and response types for the API) is licensed
under [MIT](crates/api-types/LICENSE-MIT) or
[Apache-2.0](crates/api-types/LICENSE-APACHE), at your option, so clients and
bots can use it without AGPL obligations. Calling the JSON API or the MCP
server over the network never places AGPL obligations on your code.

For a commercial license without the AGPL terms, open an issue on GitHub.
