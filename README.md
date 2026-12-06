# PoPosta

**Shared inboxes for small teams, self-hosted.** Every mailbox in PoPosta is a
group inbox: support@, hello@, billing@. Nobody has a personal mailbox. The
team reads, replies and organizes together, sees who is looking at what, and
hands drafts to each other. It shows what is waiting for a reply, how fast
the team answers, and whether the mail server is healthy. Bots and AI
assistants work in it too, under their own name and key.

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
- **Nothing falls through:** a Waiting for reply folder for conversations
  where a person is still waiting for an answer, and an activity panel that
  shows the team's replies (or everything that happened).
- **Statistics:** median response time in working hours (one server-wide
  calendar, or a mailbox's own: hours per weekday, time zone, national
  holidays, extra days off and working days), mail sent and received,
  people vs automatic mail.
- **Backup:** daily backups of everything to your own S3-compatible
  server, with restore instructions in Admin → Backup.
- **Server health for everyone:** each mailbox has a Server health page in
  plain words (mail server, disk, outgoing queue, spam blocklists, the
  domain's DNS), with a coloured dot in the menu.
- **Clear permissions:** Viewer, Drafter, User and Manager per mailbox.
- **Bots:** each bot has a name, a key, a role in every mailbox or in chosen
  ones, and optional admin permissions. Claude, Codex, Hermes or other
  assistants connect over MCP to read mail and draft replies.
- **Run it from your assistant:** a bot with admin permissions gives an AI
  assistant the admin tools: add domains and get their DNS records, create
  mailboxes, invite people, create bots, check server health.

## Features

| Area | What you get |
| --- | --- |
| Mail engine | [Stalwart](https://stalw.art) 1.2 on Postgres does SMTP and storage. Group inboxes only; one service account reaches every inbox through one JMAP session. |
| Sign-in | Standard OIDC (code flow + PKCE) with any provider (Zitadel, Dex, Keycloak, …). Settings are edited and tested from the admin UI; IdP refresh every 15 minutes ends sessions of disabled users. |
| Roles | Viewer, Drafter, User and Manager per mailbox, plus a global PoPosta admin flag. One permission check behind every API path. |
| Read state | Per person: read rows, "mark all read" watermark, unread exceptions. |
| Gmail behaviour | Labels, shared Inbox / Archive / Trash / Spam, archive for everyone, replies bring a thread back to the Inbox, Starred, Assigned to me, All mail. |
| Plus addresses | `inbox+label@` applies a label (or creates it, capped at 200, when a Manager allows it). |
| Compose | Rich text with attachments, reply-all by default, From limited to the mailbox's addresses, per-mailbox and personal signatures with `{{name}}` / `{{email}}` / `{{inbox}}` (new mailboxes start with a default one; click a tag to insert it), Send and Send & archive, 6-second server-side undo. |
| Waiting for reply | Received mail is classified by rules (no LLM): from a person, automatic (Auto-Submitted, List-Id, bulk headers, noreply senders) or a bounce. Conversations in the Inbox whose last message from a person has no answer are Waiting for reply, with a team-wide count. A short "thank you" closes a conversation. Corrections per sender or @domain are remembered. |
| Statistics | Per mailbox, last 7 or 30 days: waiting now, median response time in working hours and wall clock (team, you, and per person for PoPosta admins), mail sent, mail received per day (people vs automatic), top automatic senders. Working hours are set once for all mailboxes (Admin → System settings) and a Manager can give a mailbox its own: hours per day of the week, time zone, national public holidays (Nager.Date), extra days off and extra working days with notes, and a copy-paste check of the days with any AI chat. |
| App and notifications | Installable web app (PWA) on iPhone, iPad (iOS 16.4+, Add to Home Screen) and Android, and desktop browsers. Web Push (VAPID, RFC 8291 encryption) when new mail arrives; each person chooses per mailbox: every message, new conversations, assigned to me, or nothing; only mail from people; only during working hours; with or without sender and subject on the lock screen; test notification and device list. |
| HTTPS | Built in: on an `https://` public URL PoPosta listens on 443 and gets and renews its Let's Encrypt certificate itself (TLS-ALPN-01); plain HTTP on :3000 redirects. `POPOSTA_TLS=off` behind a reverse proxy. |
| Backup | Admin → Backup: what is (and isn't) backed up and how to restore. Daily backup of the whole Postgres server (PoPosta, and Stalwart's mail when it keeps it in Postgres) to any S3-compatible server (SigV4, path-style or virtual-host). Three ways to keep them: **incremental** (a small daily SQL file without the mail; each mail file uploaded once under `mail-files/`, deleted when no kept backup lists it; `poposta-server restore-mail-files` puts them back), **full copies** (keep the last N) or **one file, overwritten** (`poposta-latest.sql.gz`, history left to the S3 server). "Back up now", a connection test, the recent runs, and a Backup check on Server health. |
| Activity | A side panel per mailbox: by default the team's replies to people with their response time, or everything (incoming mail, sends, archiving, labels, settings). |
| Server health | Checked on the server: Stalwart, disk with a "full in N days" forecast, outgoing queue (every 15 minutes); MX, SPF, DKIM, DMARC, TLS-RPT, MTA-STS, reverse DNS and 8 spam blocklists, each verified with its test entry (hourly). Everyone in a mailbox sees its Server health page; problems that stop mail show as a banner with "Copy details for the admin". |
| DMARC and TLS reports | Report mails (DMARC aggregate, TLS-RPT) that arrive in a mailbox are read every few minutes: the zip/gzip attachment is unpacked and parsed, the results are shown on Server health and in full under Server health → Reports (who sends as your domain and whether it passed, failed encrypted deliveries), and the mail is archived or moved to Trash, per domain (archive by default). They don't count as automatic mail in the statistics. |
| Live | One WebSocket per tab; Postgres LISTEN/NOTIFY fan-out across replicas; presence (viewing / replying / typing); a "N new conversations" pill. |
| Shared drafts | Live read-only preview for the team, one editor at a time with **Take over**, mirrored to Stalwart's Drafts folder. |
| Search | Gmail operators (`from:`, `to:`, `subject:`, `has:attachment`, `in:`, `label:`, `is:unread`, `is:starred`, `before:`, `after:`) translated to JMAP queries. |
| Bots and API | A bot has a name and one key (`Authorization: Bearer ppb_…`), a role in every mailbox (new ones included) and/or in chosen mailboxes, and optional admin permissions: Admin (everything), Mailboxes, Domains, People, Health, Audit. The key and its expiry are made together and shown once, with copy-paste setup for Claude Code, Codex and Hermes and a prompt for the assistant. PoPosta admins manage bots under Admin → Bots and API keys; each mailbox's admin page lists the bots that can reach it. JSON API at `/api/v1`, MCP server at `/mcp`, docs at `/api/docs`. |
| Admin over MCP | A bot with admin permissions gets the admin tools that match them: domains and DNS records, mailboxes, aliases, members, bots, sign-in provider, server health and audit log. The first one, with full admin rights, is printed on first start. |
| Safety | HTML cleaned with ammonia and shown in a sandboxed iframe with a no-script CSP; remote images blocked until asked, then fetched through a signed proxy. Bot keys stored as hashes. Append-only audit log, including every sign-in and sign-out, with its size on disk and growth per year. |
| Admin | Mailboxes grouped by domain with storage use, size and a health dot per mailbox; aliases, icons, invites and roles, bots and API keys, sign-in settings, sessions, audit log. Admin pages use the full address (`/admin/mailboxes/info@example.com`), so info@ can exist on several domains. Deleting a mailbox can keep its mail on the mail server. A reconciler repairs Stalwart drift every 5 minutes. |
| Look | Light and dark themes, side menu or top tabs (Address book, Statistics and Server health at the foot of the menu, or behind ⋮ at the end of the tabs), works on phones. |

## Quick start: one container, set up from your assistant

```bash
docker build -t poposta .
```

```bash
docker run -d --name poposta --restart unless-stopped -p 443:443 -p 25:25 -v poposta:/data -e POPOSTA_PUBLIC_URL=https://mail.example.com -e POPOSTA_FIRST_ADMIN=you@example.com poposta
```

```bash
docker logs poposta
```

On first start the log shows an **admin key** (`ppb_…`, shown only once): a
bot with full admin rights, with ready-to-paste commands for your AI
assistant:

```bash
claude mcp add --transport http poposta-admin https://mail.example.com/mcp --header "Authorization: Bearer ppb_…"
```

Then ask your assistant, for example: *"Set up PoPosta for example.com: add
the domain and tell me which DNS records to publish, create support@ and
info@, add anna@example.com as a User to support@, and create a bot called
'Claude for Anna' that is a Drafter in support@."* It works through the admin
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
| Bot | Viewer, Drafter or User in every mailbox or in chosen ones, through its API key; never a Manager. Admin permissions are separate and chosen one by one. |
| PoPosta admin | Creates mailboxes, domains and aliases, manages everyone, sees system settings and the audit log. Reads mail only where they are a member. |

## MCP: bots and admins

The MCP server is at `/mcp` (Streamable HTTP, stateless, JSON responses).
Every key is a bot's key (`ppb_…`; keys from older versions starting with
`ppa_` keep working). What a bot gets:

| Bot has | Gets |
| --- | --- |
| A role in mailboxes (Viewer, Drafter or User) | The mailbox tools there, limited by the role. A role in chosen mailboxes wins over the role in every mailbox. |
| Admin permissions | The admin tools for those permissions: Admin (all of them, bots and keys too), Mailboxes, Domains, People, Health, Audit. |

Bots are made with `create_bot` / `new_bot_key`, in Admin → Bots and API
keys, or with `poposta-server admin-key` (full admin rights). The first one is
printed in the log on first start.

**Mailbox tools:** `list_mailboxes`, `list_threads`, `search_threads`,
`find_contacts`, `get_thread`, `create_draft`, `update_draft`, `delete_draft`, `send_draft`,
`update_thread`.

**Admin tools:** `server_info` (what is set up and what is missing),
`list_domains`, `add_domain`, `delete_domain`, `list_all_mailboxes`,
`create_mailbox`, `update_mailbox`, `delete_mailbox` (asks for the address
again; can keep the mail on the server), `add_alias`, `remove_alias`,
`add_members`, `set_member_role`, `list_users`, `set_admin`, `create_bot`,
`list_bots`, `update_bot`, `new_bot_key`, `delete_bot`, `sign_in_settings`,
`set_sign_in_provider`, `browser_sign_in_link`, `audit_log`,
`server_health` (disk and every mailbox's size and health, or one mailbox's
checks).

Every call goes through the same permission checks and audit log as the web
app. Only bots with the Admin permission can create or change bots.

### Giving a bot to someone

`create_bot` (or **New bot** in Admin → Bots and API keys) returns the key
once, with the setup for each client. For a bot on `support@`
(`poposta-support`):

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

It also returns a prompt for the assistant that explains the bot's mailboxes,
roles and rules (a Drafter puts every reply in a shared draft for the team to
send).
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
deploy/dev/      Docker Compose for Postgres, Stalwart (+ Dex, Mailpit with --profile dev); builder image
deploy/docker/   entrypoint of the all-in-one image (Dockerfile at the top level)
deploy/release/  files of the release tarball: example env, systemd unit, INSTALL.md
deploy/DISASTER-RECOVERY.md  what to back up and how to restore
.github/workflows/release.yml  images on GHCR and GitHub Releases (see RELEASING.md)
deploy/firewall/ nftables example for a public server: only SMTP is public
docs/          the project page (GitHub Pages)
tools/mail-health/ weekly report run from a laptop: the server's checks plus DMARC reports, Stalwart version, SMTP certificate, Postgres, errors, backup age
tools/site-report/ analytics snapshot of the project page
```

## Install with Docker

One container runs PoPosta with its own Postgres and Stalwart and sets them up
on first start. Released images are on GitHub's registry
(`ghcr.io/buzag/poposta:<version>`, `:latest`, or `:edge` for the newest
`main`; linux/amd64 and arm64), and each
[release](https://github.com/buzag/poposta/releases) also has a tarball for
installing without Docker. Or build the image yourself, then start it:

```bash
docker build -t poposta .
```

```bash
docker run -d --name poposta --restart unless-stopped -p 443:443 -p 25:25 -v poposta:/data -e POPOSTA_PUBLIC_URL=https://mail.example.com -e POPOSTA_FIRST_ADMIN=you@example.com poposta
```

With an `https://` public URL PoPosta serves HTTPS on port 443 itself and gets
its certificate from Let's Encrypt over that same port, so point the DNS name
at the server and keep 443 reachable from the internet. Behind a reverse proxy
that handles TLS, set `POPOSTA_TLS=off` and publish port 3000 instead.
Optional: `POPOSTA_ACME_EMAIL` (expiry warnings from Let's Encrypt),
`POPOSTA_ACME_STAGING=true` (test certificates), `POPOSTA_HTTPS_ADDR`
(default `0.0.0.0:443`). On https PoPosta is also an installable app with
notifications on iPhone, iPad and Android (account menu → Notifications).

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
| `POPOSTA_PUBLIC_URL` | `http://localhost:3000` | The address people open. With `https://`, PoPosta serves HTTPS on 443 with a Let's Encrypt certificate and cookies are secure-only. |
| `POPOSTA_TLS` | `auto` | `off` when a reverse proxy (Caddy, Traefik, nginx) handles HTTPS in front of port 3000. |
| `POPOSTA_ACME_EMAIL` | | Contact address for Let's Encrypt (certificate expiry warnings). |
| `POPOSTA_FIRST_ADMIN` | | Email of the first PoPosta admin. Required unless `OIDC_*` is set. |
| `POPOSTA_MAIL_HOSTNAME` | host of the public URL | Mail server name (SMTP greeting, TLS). First start only. |
| `POPOSTA_MAIL_DOMAIN` | the hostname without its first label | First mail domain (`mail.example.com` → `example.com`). First start only; add more domains in Admin. |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | | Start with this provider instead of the setup link. |
| `STALWART_ACME` | `false` | `true` lets Stalwart ask Let's Encrypt for a certificate for the mail hostname over port 443. Only with `POPOSTA_TLS=off`: with built-in HTTPS, PoPosta holds 443 and moves Stalwart's HTTPS listener to 8443. |
| `DATABASE_URL` | bundled Postgres | Use your own Postgres instead. |
| `STALWART_URL` | bundled Stalwart | Use your own Stalwart 1.2 instead; then also set `STALWART_ADMIN_USER`, `STALWART_ADMIN_SECRET`, `STALWART_SERVICE_USER` and `STALWART_SERVICE_SECRET`. |
| `STALWART_DATABASE_URL` | the bundled Postgres | Where a new bundled Stalwart keeps its data (`postgres://user:password@host/stalwart`). With your own `DATABASE_URL` and no `STALWART_DATABASE_URL`, it uses RocksDB in `/data/stalwart/db`. First start only. |

- **Ports:** 443 is the web app and API over HTTPS (3000 is plain HTTP for
  a reverse proxy and the health check; with built-in HTTPS it redirects to
  443), 25 is incoming mail. Nobody reads
  mail over IMAP, so 143/993 stay closed. Don't publish Stalwart's 8080: it is
  the internal management API.
- **Data:** everything lives in the `/data` volume: `secrets.env` (generated
  internal passwords; keep a copy elsewhere), `postgres/` with the databases
  `poposta` and `stalwart` (the mail), and `stalwart/config.json`. Admin →
  Backup therefore holds everything, mail included. Images set up before
  0.1.0 keep the mail in RocksDB (`/data/stalwart/db`) instead: back up their
  whole volume. See [deploy/DISASTER-RECOVERY.md](deploy/DISASTER-RECOVERY.md).
- **Mail delivery:** Stalwart sends directly to the recipients' servers over
  port 25, which some hosting providers block for outgoing traffic. Point the
  domain's MX at the mail hostname and publish SPF, DKIM and DMARC before you
  send.

### On a public server

- **DNS:** an A record for the mail hostname (e.g. `mail.example.com`) and a
  matching reverse DNS (PTR) entry at your hosting provider; then MX, SPF,
  DKIM and DMARC from `add_domain` / `list_domains`. Gmail checks the RSA
  DKIM key (it ignores Ed25519), so publish both.
- **Firewall:** ports 25 and 443 need to be public (443 also for the
  Let's Encrypt certificate). To keep the web app private, leave 443 closed
  and reach it over a VPN with `POPOSTA_TLS=off`. Keep SSH and Stalwart's
  management port 8080 private. `deploy/firewall/` has an nftables example
  that opens only SMTP, HTTPS and WireGuard on the public interface (adjust
  `eth0` and the VPN port).
- **TLS:** with built-in HTTPS and the mail hostname as the public URL's
  host, PoPosta gives its Let's Encrypt certificate to Stalwart too (and
  again after each renewal), so SMTP STARTTLS presents a trusted
  certificate. Otherwise Stalwart needs its own certificate (`STALWART_ACME`
  or one you add); a self-signed one works between mail servers, but not
  with MTA-STS.
- **MTA-STS** (senders must use TLS with a valid certificate): publish
  `mta-sts.<domain>` as a CNAME to the mail hostname and restart PoPosta: it
  adds that name to its certificate and serves the policy at
  `https://mta-sts.<domain>/.well-known/mta-sts.txt`. Then publish the
  `_mta-sts` TXT record from the domain's DNS list. Stalwart's MTA-STS
  setting starts in `testing` mode; switch it to `enforce` after a week of
  clean TLS reports (`_smtp._tls`).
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
docker compose --profile dev up -d         # postgres, stalwart + dex, mailpit (dev only)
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
`studionorth.test`). Its admin credential lives only in `stalwart-admin.env`
and `poposta.env` on the VM. For a first setup, start Stalwart with a
temporary recovery admin and let PoPosta finish it:

```bash
STALWART_RECOVERY_ADMIN=admin:$(openssl rand -hex 16) docker compose up -d stalwart   # note the password
docker run --rm --network host -v poposta-target:/work/target -v "$PWD":/out \
  -e STALWART_RECOVERY_ADMIN=admin:<that password> -e POPOSTA_MAIL_HOSTNAME=mail.example.com -e POPOSTA_MAIL_DOMAIN=example.com \
  -e STALWART_DATABASE_URL=postgres://poposta:poposta-dev@127.0.0.1:5432/stalwart \
  poposta-builder /work/target/release/poposta-server stalwart-bootstrap /out/stalwart-admin.env
docker compose up -d --force-recreate stalwart                                         # without the recovery admin
```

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

Native mobile apps (the web app installs on phones), webhooks, sharing one
socket between tabs.

## License

Copyright 2026 buzag.

PoPosta is source-available under the
[Functional Source License 1.1, Apache 2.0 Future License](LICENSE)
(`FSL-1.1-ALv2`):

- **Free to use:** use, change and self-host it at no cost, also in a
  company and in production, and install and run it for your clients.
- **Not without permission:** selling PoPosta, or offering it to others as a
  commercial hosted service (or any product that competes with it), needs a
  commercial license. Open an issue on GitHub to ask for one.
- **Open later:** two years after each release, that release is also
  available under the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0).

Version 0.1.0 was released under the GNU Affero General Public License v3.0
only (`AGPL-3.0-only`) and stays available under it; later versions are
FSL-1.1-ALv2.

`crates/api-types` (the request and response types for the API) is licensed
under [MIT](crates/api-types/LICENSE-MIT) or
[Apache-2.0](crates/api-types/LICENSE-APACHE), at your option, so clients and
bots can use it freely. Calling the JSON API or the MCP server over the
network places no license obligations on your code.

The bundled [Stalwart](https://stalw.art) mail server is AGPL-3.0, its own
license; PoPosta talks to it over the network.

### Contributing

Pull requests are welcome. By sending one you agree that buzag may license
your contribution under FSL-1.1-ALv2, under the Apache License 2.0 (as the
future license does), and under commercial licenses.
