<p align="center"><img src="docs/favicon.svg" width="72" alt=""></p>

<h1 align="center">PoPosta</h1>

<p align="center"><b>The shared inbox that is its own mail server.</b><br>
support@, hello@ and billing@ for your whole team, on your own server,<br>
with AI assistants that draft and people who send.</p>

<p align="center">
<a href="https://github.com/buzag/poposta/releases"><img alt="Release" src="https://img.shields.io/github/v/release/buzag/poposta?color=5746a3"></a>
<a href="LICENSE"><img alt="License: FSL-1.1" src="https://img.shields.io/badge/license-FSL--1.1-5746a3"></a>
<img alt="amd64 and arm64" src="https://img.shields.io/badge/docker-amd64%20%7C%20arm64-5746a3">
</p>

<p align="center"><a href="https://poposta.com">Website</a> · <a href="INSTALL.md">Install guide</a> · <a href="FEATURES.md">All features</a> · <a href="https://github.com/buzag/poposta/releases">Releases</a></p>

---

Shared team mail usually means one password passed around, forwarding rules,
or a help desk that turns every email into a ticket and charges per person.
PoPosta keeps one copy of the mail and gives every teammate their own read
state, role and history on top. It feels like Gmail, works like a team,
and runs in **one Docker container**, mail server included.

> **Status:** young (0.10) and in active development. It runs real mail every
> day at poposta.com; expect rough edges and back up before upgrading.

## Why PoPosta

- 📮 **It is the mail server.** No Gmail or Microsoft 365 seats, no IMAP
  connectors. One container brings the web app, the
  [Stalwart](https://stalw.art) mail server, Postgres and an automatic HTTPS
  certificate.
- 🤖 **AI teammates with guardrails.** Claude, Codex or any MCP assistant
  joins a mailbox under its own name and key. As a *Drafter* it writes
  replies; a person reviews and sends. Every step is in the audit log.
- 🗣️ **Set it up by asking.** The first start prints an admin key for your
  AI assistant: *"add example.com, create support@, invite Anna"*, and it's
  done.
- 👀 **No double replies.** Live presence ("Judit is replying"), shared
  drafts with one editor at a time, and a warning when someone just answered.
- ⏱️ **Nothing falls through.** A *Waiting for reply* folder for people still
  waiting on you, a badge on every conversation that says whether it needs an
  answer (or is just a notification), and response times counted in your
  working hours and holidays.
- ✅ **Mail that arrives.** Plain-words health checks for DNS (SPF, DKIM,
  DMARC, MTA-STS), blocklists, disk and queue; DMARC and TLS reports are read
  for you.
- 💸 **No per-seat fees.** Free for your company, however many people. Hosted
  shared inboxes typically cost $14–$85 per person per month.

Also: Gmail habits (archive, labels, search operators, undo), an installable
app with push notifications on iPhone and Android, daily backups to S3 with
the mail included, a retention rule that keeps mail 180 days even in Trash,
and sign-in through your own OpenID Connect provider.
[Everything it does →](FEATURES.md)

## Install

You need a Linux server with Docker, a domain, and ports 25 and 443 open.

```bash
docker run -d --name poposta --restart unless-stopped \
  -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com \
  ghcr.io/buzag/poposta:0.10
```

```bash
docker exec poposta cat /data/poposta/setup-link.txt
```

That is the setup link for the browser (an admin key for your AI assistant
is next to it, in `first-admin-key.txt`). Open the link, set everything up
and connect your sign-in provider: the first person who signs in with it
becomes the admin. The [install guide](INSTALL.md) walks you through DNS,
sign-in, mailboxes and backups, step by step.

**Or let your AI agent do it.** Give Claude Code, Codex or another agent
with access to your server this prompt:

> Install and securely configure PoPosta on my server by following
> https://poposta.com/install.md. Ask me only for information you cannot
> determine automatically, and verify that everything works before
> finishing.

`docker exec poposta poposta-server doctor` checks a running installation;
the web app can also be limited to your LAN or VPN
([private web app](INSTALL.md#private-web-app)).

## How it fits together

```
Your team (web, phone app) · AI assistants (MCP) · programs (JSON API)
                           │
┌─────────────── one PoPosta container ───────────────┐
│ PoPosta   roles, read state, presence, drafts,      │
│           statistics, health checks, HTTPS          │
│ Stalwart  SMTP in and out, mail storage             │
│ Postgres  PoPosta's data and the mail               │
└─────────────────────────────────────────────────────┘
                           │
             the internet's mail (port 25)
```

## Learn more

| | |
| --- | --- |
| [INSTALL.md](INSTALL.md) | Installing, DNS, sign-in, upgrading, settings, troubleshooting |
| [FEATURES.md](FEATURES.md) | Every feature, the roles, bots and MCP tools |
| [deploy/DISASTER-RECOVERY.md](deploy/DISASTER-RECOVERY.md) | What is backed up and how to restore |
| [DEVELOPMENT.md](DEVELOPMENT.md) | Code layout, dev environment, tests |
| [RELEASING.md](RELEASING.md) | How releases and images are made |

## Not yet

Native mobile apps (the web app installs on phones), webhooks, sharing one
socket between tabs.

## Contributing

Pull requests are welcome, into the `dev` branch: see
[CONTRIBUTING.md](CONTRIBUTING.md). Security problems go privately through
[SECURITY.md](SECURITY.md).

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
