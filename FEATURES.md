# PoPosta: features and reference

Everything PoPosta does, the roles, and how bots and AI assistants connect.
New here? Start with the [README](README.md) and the [install guide](INSTALL.md).

## Everything, by area

| Area | What you get |
| --- | --- |
| Mail engine | [Stalwart](https://stalw.art) 1.2 on Postgres does SMTP and storage. Group inboxes only; one service account reaches every inbox through one JMAP session. |
| Sign-in | Standard OIDC (code flow + PKCE) with any provider (Zitadel, Dex, Keycloak, …). Settings are edited and tested from the admin UI; IdP refresh every 15 minutes ends sessions of disabled users. A new install starts with a setup link; the first person who signs in with the provider becomes the admin. New people need an invitation; unverified emails are refused. `poposta-server sign-in-link` is the way back in when no admin can sign in. New people get an invitation email that says what account they need. |
| Roles | Viewer, Drafter, User and Manager per mailbox, plus a global PoPosta admin flag. One permission check behind every API path. |
| Read state | Per person: read rows, "mark all read" watermark, unread exceptions. |
| Gmail behaviour | Labels, shared Inbox / Archive / Trash / Spam, archive for everyone, replies bring a thread back to the Inbox, Starred, Assigned to me (what is still in the Inbox), All mail. |
| Trash and retention | Trash and Spam are emptied automatically 30 days after mail is put there (the list says when, per conversation). A retention rule keeps every message at least 180 days after it was sent or received, also in Trash: set by a PoPosta admin for all mailboxes (Admin → Mailboxes) or per mailbox, or "allow deleting at once". Only Managers can delete forever, and only once the rule allows it. Stalwart's own Trash expiry is switched off so it can't delete mail the rule keeps. |
| Plus addresses | `inbox+label@` applies a label (or creates it, capped at 200, when a Manager allows it). |
| Compose | Rich text with attachments, reply-all by default, From limited to the mailbox's addresses, per-mailbox and personal signatures with `{{name}}` / `{{email}}` / `{{inbox}}` (new mailboxes start with a default one; click a tag to insert it), Send and Send & archive, 6-second server-side undo. |
| Templates | Canned messages, as in Gmail: a name, an optional subject and rich text, never a signature. The Templates button in every message you write inserts one (it becomes the text when nothing is written yet and fills an empty subject; otherwise it goes in at the cursor), saves the draft as a new template, overwrites one with the draft, or deletes one (after a confirmation). **Team** templates belong to a mailbox: everyone in it can use them, its Users and Managers change them. **Only me** templates are personal, per mailbox. Each mailbox has a Templates page to write, rename and delete them, and "Write with it". Bots list, read, create, change, delete and apply them over MCP. |
| Waiting for reply | Received mail is classified by rules (no LLM): from a person, automatic (Auto-Submitted, List-Id, bulk headers, noreply senders) or a bounce. Conversations in the Inbox whose last message from a person has no answer are Waiting for reply, with a team-wide count. A short "thank you" closes a conversation. Every row in the list carries a badge (not a label) that says why: *Needs reply*, *No reply needed*, *Automatic*, *Bounce* or *Report*, with the reason in its tooltip; the conversation view explains it and offers "It's from a person" or "Mark the sender as automatic". Corrections per sender or @domain are remembered. |
| Overview | The first page of All inboxes: per mailbox, what is **for you** (assigned to you and still in the Inbox, or a draft you haven't sent), what needs a reply with **nobody on it** (including "Draft ready": a bot or a Drafter wrote a draft that someone must send) and what **colleagues** are handling (replying now, assigned, or a draft changed within the last working day). Longest waiting first; mailboxes with something for you come first and quiet ones share a line. "Take it" assigns a conversation to you only if nobody else has it. Live: rows change in place without moving. The rules are fixed (no LLM). It can be the start page. |
| Statistics | Per mailbox, last 7 or 30 days: waiting now, median response time in working hours and wall clock (team, you, and per person for PoPosta admins), mail sent, mail received per day (people vs automatic), top automatic senders. Working hours are set once for all mailboxes (Admin → Working hours, with a list of which mailboxes have their own) and a Manager can give a mailbox its own: hours per day of the week, time zone, national public holidays (Nager.Date), extra days off and extra working days with notes, all in one list of days while editing (work a public holiday, add or remove days), and a copy-paste check of the days with any AI chat. |
| App and notifications | Installable web app (PWA) on iPhone, iPad (iOS 16.4+, Add to Home Screen) and Android, and desktop browsers. Web Push (VAPID, RFC 8291 encryption) when new mail arrives; each person chooses per mailbox: every message, new conversations, assigned to me, or nothing; only mail from people; only during working hours; with or without sender and subject on the lock screen; test notification and device list. |
| HTTPS | Built in: on an `https://` public URL PoPosta listens on 443 and gets and renews its Let's Encrypt certificate itself (TLS-ALPN-01); plain HTTP on :3000 redirects. `POPOSTA_TLS=off` behind a reverse proxy. |
| Private web app | `POPOSTA_WEB_ALLOW` (IP ranges and `lan`, `vpn`, `localhost`) limits the web app, API and MCP to a LAN or VPN such as NetBird or Tailscale; everyone else gets a plain 403. Let's Encrypt, the MTA-STS policy, `/healthz` and mail stay public. `POPOSTA_TRUSTED_PROXIES` for a reverse proxy in front. Warns when the allowlist covers the container's gateway (Docker's IPv6 port proxy). |
| Operator commands | `poposta-server doctor` (the installation's health, checked now: database, mail server, disk, queue, backup, ports 25 in and out, sign-in, web access, HTTPS, DNS, blocklists, each with a fix), `preflight` (is a machine ready, before installing: ports, memory, disk, outgoing 25, NAT, A/AAAA, PTR, existing MX; runs in the image without an installation), `dns-records`, `audit` (security review: admins, keys, secrets on disk, failed sign-ins, web access, backups, version) and `upgrade-check` (newer releases and what to read first). All read only, with `--json` and exit codes 0/1/2. Agent-readable docs at https://poposta.com/llms.txt. |
| Import from Gmail | `poposta-server import-mbox` loads Gmail's export (Google Takeout `.mbox`) into a mailbox: labels become labels, Inbox, Sent, Starred and Unread carry over, the rest is archived; drafts, chats, Spam and Trash are skipped unless asked. `--dry-run` shows what would happen, `--label` marks every imported message, and running it again skips what is already there. |
| Backup | Admin → Backup: what is (and isn't) backed up and how to restore. Daily backup of the whole Postgres server (PoPosta, and Stalwart's mail when it keeps it in Postgres) to any S3-compatible server (SigV4, path-style or virtual-host). Three ways to keep them: **incremental** (a small daily SQL file without the mail; each mail file uploaded once under `mail-files/`, deleted when no kept backup lists it; `poposta-server restore-mail-files` puts them back), **full copies** (keep the last N) or **one file, overwritten** (`poposta-latest.sql.gz`, history left to the S3 server). "Back up now", a connection test, the recent runs, and a Backup check on Server health. |
| Activity | A side panel per mailbox: by default the mail the team sent (replies with their response time, and new messages), or everything (incoming mail, sends, archiving, labels, settings). |
| Server health | Checked on the server: Stalwart, disk with a "full in N days" forecast, outgoing queue (every 15 minutes); MX, SPF, DKIM, DMARC, TLS-RPT, MTA-STS, reverse DNS and 8 spam blocklists, each verified with its test entry (hourly). Everyone in a mailbox sees its Server health page; problems that stop mail show as a banner with "Copy details for the admin". |
| DMARC and TLS reports | Report mails (DMARC aggregate, TLS-RPT) that arrive in a mailbox are read every few minutes: the zip/gzip attachment is unpacked and parsed, the results are shown on Server health and in full under Server health → Reports (who sends as your domain and whether it passed, failed encrypted deliveries), and the mail is moved to Trash or archived, per domain (Trash by default: it stays there at least 30 days). They don't count as automatic mail in the statistics. |
| Live | One WebSocket per tab; Postgres LISTEN/NOTIFY fan-out across replicas; presence (viewing / replying / typing); a "N new conversations" pill. |
| Shared drafts | Live read-only preview for the team, one editor at a time with **Take over**, mirrored to Stalwart's Drafts folder. A click in the Drafts list opens the draft full screen; the bin at the end of its row discards it, with a few seconds to undo. |
| Compose window | Opens full screen; Esc or the shrink button makes it a window beside your mail. Drag it by its title bar, resize it by any edge or corner (this browser remembers both), double-click the title bar to put it back. |
| Search | Gmail operators (`from:`, `to:`, `subject:`, `has:attachment`, `in:`, `label:`, `is:unread`, `is:starred`, `before:`, `after:`) translated to JMAP queries. |
| Bots and API | A bot has a name and one key (`Authorization: Bearer ppb_…`), a role in every mailbox (new ones included) and/or in chosen mailboxes, and optional admin permissions: Admin (everything), Mailboxes, Domains, People, Health, Audit. The key and its expiry are made together and shown once, with copy-paste setup for Claude Code, Codex and Hermes and a prompt for the assistant. PoPosta admins manage bots under Admin → Bots and API keys; each mailbox's admin page lists the bots that can reach it. JSON API at `/api/v1`, MCP server at `/mcp`, docs at `/api/docs`. |
| Admin over MCP | A bot with admin permissions gets the admin tools that match them: domains and DNS records, mailboxes, aliases, members, bots, sign-in provider, server health and audit log. The first one, with full admin rights, is made on first start and left in `/data/poposta/first-admin-key.txt`. |
| Safety | HTML cleaned with ammonia and shown in a sandboxed iframe with a no-script CSP; remote images blocked until asked, then fetched through a signed proxy. Bot keys stored as hashes. Append-only audit log, including every sign-in and sign-out, with its size on disk and growth per year. |
| Admin | Mailboxes grouped by domain with storage use, size and a health dot per mailbox; a catch-all mailbox per domain for mail to addresses that don't exist (off by default); each domain's DNS records to copy or download as a zone file (BIND format) for DNS providers that import one, such as Cloudflare or Hostinger; aliases, icons, invites and roles, bots and API keys, sign-in settings, sessions, audit log. Admin pages use the full address (`/admin/mailboxes/info@example.com`), so info@ can exist on several domains. Deleting a mailbox can keep its mail on the mail server. A reconciler repairs Stalwart drift every 5 minutes. |
| Look | Light and dark themes, side menu or top tabs (Address book, Templates, Statistics and Server health at the foot of the menu, or behind ⋮ at the end of the tabs), works on phones. |

## Roles

| Role | Can |
| --- | --- |
| Viewer | Read and search the mailbox, with their own read/unread state. |
| Drafter | Everything a Viewer can, plus write, edit and discard shared drafts. Can't send: a User reviews and sends. |
| User | Everything a Drafter can, plus send, label, archive, star, trash, spam and assign, and change team templates. |
| Manager | Everything a User can, plus manage the mailbox's people, bots and settings, and delete mail forever from Trash or Spam (once the retention rule allows it). |
| Bot | Viewer, Drafter or User in every mailbox or in chosen ones, through its API key; never a Manager. Admin permissions are separate and chosen one by one. |
| PoPosta admin | Creates mailboxes, domains and aliases, manages everyone, sees system settings and the audit log. Reads mail only where they are a member. |

## Bots, the API and MCP

The MCP server is at `/mcp` (Streamable HTTP, stateless, JSON responses).
Every key is a bot's key (`ppb_…`; keys from older versions starting with
`ppa_` keep working). What a bot gets:

| Bot has | Gets |
| --- | --- |
| A role in mailboxes (Viewer, Drafter or User) | The mailbox tools there, limited by the role. A role in chosen mailboxes wins over the role in every mailbox. |
| Admin permissions | The admin tools for those permissions: Admin (all of them, bots and keys too), Mailboxes, Domains, People, Health, Audit. |

Bots are made with `create_bot` / `new_bot_key`, in Admin → Bots and API
keys, or with `poposta-server admin-key` (full admin rights). The first one is
made on first start and left in `/data/poposta/first-admin-key.txt` (root
only; the log says where).

**Mailbox tools:** `list_mailboxes`, `list_threads`, `search_threads`,
`find_contacts`, `get_thread`, `create_draft`, `update_draft`, `delete_draft`, `send_draft`,
`update_thread`, and for templates `list_templates`, `get_template`, `create_template`,
`update_template`, `delete_template` and `apply_template` (a new draft or a reply from a
template). Team templates need the User role to change; personal ones belong to the bot.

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
