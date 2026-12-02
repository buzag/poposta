# PoPosta

A self-hosted mail platform where every mailbox is a **shared group inbox**.
Nobody has a personal mailbox. Stalwart handles SMTP and storage; the Rust
backend owns identity, permissions, per-user read state, live presence,
shared drafts and client sync. The web app is Leptos (server-rendered, then
hydrated as WASM) and follows the PoPosta prototype's look.

## What is in this build

| Area | Status |
| --- | --- |
| Mail engine | Stalwart 1.2 on Postgres. Group inboxes only; one service account reaches every inbox through one JMAP session. |
| Login | Standard OIDC (code flow + PKCE). Dex in dev; any provider works with issuer, client id and secret. Users keyed by issuer + subject, re-linked by verified email. IdP refresh every 15 min ends sessions of disabled users. |
| Permissions | Viewer / Agent / Manager per inbox, PoPosta admin flag. One permission check for every API path. |
| Read state | Per user: read rows, "mark all read" watermark, unread exceptions. Stalwart's `$seen` is ignored. |
| Gmail behaviour | Labels = JMAP mailboxes, shared Inbox/Archive/Trash/Spam, archive for everyone, new reply returns a thread to the Inbox, Starred, Assigned to me, All mail. |
| Plus addresses | `inbox+label@` applies an existing label (or creates it, capped at 200, when the Manager enables it). Applied by the backend on the new-mail event. |
| Compose | Reply-all default, From limited to the inbox's addresses/aliases, shared signature library with a personal default and `{{name}}`/`{{email}}`/`{{inbox}}`, Send and Send & archive, 6-second server-side undo. |
| Undo | Every thread action returns a 6-second undo token; undoing an archive restores it for everyone. |
| Live | One WebSocket per tab; Postgres LISTEN/NOTIFY fan-out across replicas; presence (viewing / replying / typing) expires after 30 s; new mail shows a "N new conversations" pill if you have scrolled. |
| Shared drafts | Visible to the inbox as a live read-only preview, one editor at a time with **Take over**, mirrored to Stalwart's Drafts folder; "Péter sent a reply 20 seconds ago — review before sending?". |
| Search | Gmail operators (`from:`, `to:`, `subject:`, `has:attachment`, `in:`, `label:`, `is:unread`, `is:starred`, `before:`, `after:`) translated to JMAP `Email/query`; `is:unread` uses our read tables. |
| Safety | HTML cleaned with ammonia, shown in a sandboxed iframe with a no-script CSP; remote images blocked until asked, then fetched through a signed image proxy. Append-only audit log. |
| Admin | Create inboxes (Stalwart group + service-account membership + first signature), aliases, invites and roles, plus-address label mode, audit log viewer. A reconciler repairs Stalwart drift every 5 minutes. |

Not in this build (later phases of the plan): mobile apps and `client-core`,
push notifications, the MCP server, bots/API keys/webhooks, SharedWorker socket
sharing between tabs, attachment uploads in the composer.

## Layout

```
crates/
  api-types/   request/response types shared by server and clients
  core/        search parsing, reply recipients, plus-address details, signatures
  stalwart/    JMAP + management (x:Account, x:Domain) client, EventSource push
  server/      Axum: /api/v1, /api/v1/live, OIDC, sync, sender, reconciler, seed
  web/         Leptos app (SSR + hydrate)
deploy/dev/    Docker Compose for Postgres, Stalwart, Dex; builder image
```

## Dev environment (runs on the dev VM, not your laptop)

Everything runs in Docker on the Flatcar VM `poposta.netbird.local`:

```bash
ssh core@poposta.netbird.local
cd ~/poposta/deploy/dev
docker compose up -d                       # postgres, stalwart, dex
cp poposta.example.env poposta.env         # then fill in the secrets
./run.sh seed                              # inboxes, labels, invites, sample mail
./run.sh                                   # build + serve on :3000
```

Open http://poposta.netbird.local:3000 and sign in as one of the dev users
(password `poposta`): `admin@example.com` (PoPosta admin, Manager everywhere),
`judit@example.com` and `szabi@example.com` (Agents in every inbox — use two
browsers to try presence and shared drafts), `sophie@studionorth.test` (Agent),
`jamie@studionorth.test` (Agent / Viewer), `taylor@studionorth.test` (Viewer).

Stalwart is configured through its bootstrap API (Postgres data store, domain
`studionorth.test`). Its admin credential lives only in `poposta.env` on the VM.

### Mail in dev: Mailpit plays the outside world

The dev box never talks to real mail servers.

- **Outgoing:** Stalwart routes every non-local recipient to Mailpit
  (`x:MtaRoute` "mailpit", 127.0.0.1:1025). See what PoPosta sent at
  http://poposta.netbird.local:8025.
- **Incoming:** `deploy/dev/send-test-mail.sh` delivers a message over SMTP
  port 25 as an outside sender (curl only; works from the Mac). Set
  `FROM=` and `IN_REPLY_TO=` to make it a reply in an existing thread, or use a
  plus address such as `hello+finance@studionorth.test` to try auto-labels.
- **Reply from Mailpit:** open a captured message and use **Release** to deliver
  it into an inbox. Release only allows `@studionorth.test` recipients.

Stalwart applies routing/SMTP changes only after `docker compose restart stalwart`.
Dev-only Stalwart settings: spam threshold 20 (was 5), EHLO FQDN check skipped
for loopback (Mailpit), outbound route `mailpit` instead of `mx`.

## Tests

```bash
./deploy/dev/cargo.sh cargo test --workspace --exclude poposta-web
```
