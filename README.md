# PoPosta

**Shared inboxes for small teams, self-hosted.** Every mailbox in PoPosta is a
group inbox: support@, hello@, billing@. Nobody has a personal mailbox. The
team reads, replies and organizes together, sees who is looking at what, and
hands drafts to each other. Bots and AI assistants can join a mailbox with
their own key.

Project page: <https://buzag.github.io/poposta/>

> Status: in active development. It runs well in the dev setup below and as
> a single Docker container, but it hasn't been used in production yet.

## Why

Shared mail usually means one password passed around, or forwarding rules into
personal inboxes. PoPosta keeps one copy of the mail and gives each person
their own read state, role and history on top of it:

- **Gmail habits:** archive, labels, stars, search operators, undo.
- **Team awareness:** live presence ("Judit is replying"), shared drafts with
  one editor at a time and **Take over**, warnings when someone else just
  replied.
- **Clear permissions:** Viewer, Drafter, User and Manager per mailbox.
- **Bots:** an API key per bot, scoped to one mailbox, plus an MCP server so
  Claude, ChatGPT or other assistants can read and draft replies.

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
| Bots and API | Bots belong to one mailbox and use one key (`Authorization: Bearer ppb_…`). The key and its expiry are made together and shown once, with a ready-to-paste prompt for an AI assistant. JSON API at `/api/v1`, MCP server at `/mcp`, docs at `/api/docs`. |
| Safety | HTML cleaned with ammonia and shown in a sandboxed iframe with a no-script CSP; remote images blocked until asked, then fetched through a signed proxy. Bot keys stored as hashes. Append-only audit log. |
| Admin | Mailboxes grouped by domain, aliases, icons, invites and roles, bots, sign-in settings, sessions, audit log. A reconciler repairs Stalwart drift every 5 minutes. |
| Look | Light and dark themes, works on phones. |

## Roles

| Role | Can |
| --- | --- |
| Viewer | Read and search the mailbox, with their own read/unread state. |
| Drafter | Everything a Viewer can, plus write, edit and discard shared drafts. Can't send: a User reviews and sends. |
| User | Everything a Drafter can, plus send, label, archive, star, trash, spam and assign. |
| Manager | Everything a User can, plus manage the mailbox's people, bots and settings. |
| Bot | Viewer, Drafter or User in exactly one mailbox, through its API key. Never a Manager. |
| PoPosta admin | Creates mailboxes, domains and aliases, manages everyone, sees system settings and the audit log. Reads mail only where they are a member. |

## Bots, the API and MCP

1. On a mailbox's admin page, switch the add box to **Add bot**, pick a name,
   a role and a key expiry.
2. Copy the key, or the ready-made prompt for ChatGPT or Claude, right away:
   it is shown once. Click the bot in the members list to rename it, change
   its role, or generate a new key with a new expiry (the old key stops at
   once).
3. Programs call the JSON API at `/api/v1`; AI agents connect to `/mcp`
   (Streamable HTTP, stateless), for example:

```bash
claude mcp add --transport http poposta https://your-poposta/mcp \
  --header "Authorization: Bearer ppb_…"
```

MCP tools: `list_mailboxes`, `list_threads`, `search_threads`, `get_thread`,
`create_draft`, `update_draft`, `delete_draft`, `send_draft`, `update_thread`.
Every call goes through the same permission checks as a person's.

## Layout

```
crates/
  api-types/   request/response types shared by server and clients
  core/        search parsing, reply recipients, plus-address details, signatures
  stalwart/    JMAP + management client, EventSource push
  server/      Axum: /api/v1, /api/v1/live, /mcp, OIDC, sync, sender, reconciler, seed
  web/         Leptos app (server-rendered, then hydrated as WASM)
deploy/dev/    Docker Compose for Postgres, Stalwart, Dex, Mailpit; builder image
deploy/docker/ entrypoint of the all-in-one image (Dockerfile at the top level)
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

Then run `docker logs poposta`: it prints a one-time setup link. Open it to sign
in as `POPOSTA_FIRST_ADMIN`, enter your OIDC provider (Zitadel, Keycloak,
Authentik, Google, …) under Admin → System settings and use **Save and test
sign-in**. When that works, the provider is active and the setup link stops
working. Create mailboxes, invite people, and publish the DNS records listed
under each domain in Admin → Mailboxes.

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

The dev box never talks to real mail servers.

- **Outgoing:** Stalwart routes every non-local recipient to Mailpit. See what
  PoPosta sent at http://poposta.netbird.local:8025.
- **Incoming:** `deploy/dev/send-test-mail.sh` delivers a message over SMTP
  port 25 as an outside sender (curl only). Set `FROM=` and `IN_REPLY_TO=` to
  make it a reply in an existing thread, or use a plus address such as
  `hello+finance@studionorth.test` to try auto-labels.
- **Reply from Mailpit:** open a captured message and use **Release** to
  deliver it into a mailbox (only `@studionorth.test` recipients).

Stalwart applies routing/SMTP changes only after `docker compose restart stalwart`.
Dev-only Stalwart settings: spam threshold 20 (was 5), EHLO FQDN check skipped
for loopback (Mailpit), outbound route `mailpit` instead of `mx`.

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
