# Install PoPosta: runbook for AI agents

You are an AI agent (Claude Code, Codex or similar) with shell access to a
server, asked to install PoPosta on it. Follow these steps in order. They
are written for you; people can follow them too. The same procedure in prose
for humans: [INSTALL.md](https://github.com/buzag/poposta/blob/main/INSTALL.md).

- PoPosta version: **0.10** (`ghcr.io/buzag/poposta:0.10`). Index of all agent
  docs: [llms.txt](https://poposta.com/llms.txt).
- What you install: one Docker container with the web app, its mail server
  (Stalwart), Postgres and a Let's Encrypt certificate. Everything persistent
  is in one Docker volume.
- PoPosta works without any AI service. You are only the installer.

## Rules for the whole installation

1. **Secrets never enter the conversation.** Don't print, echo, `cat` into
   your output, or ask the user to paste: passwords, API tokens, the admin
   key (`ppb_…`), the setup link, DNS provider tokens, S3 keys. Pass them by
   reference instead: a file on the server, an environment variable, or
   command substitution (`$(…)`) whose output you don't display. When the
   user must see one, tell them the command to run themselves.
2. **Ask before consequential changes**, and wait for a clear yes: installing
   packages (Docker), changing a firewall, changing DNS, stopping or
   reconfiguring any existing service, replacing an existing PoPosta.
3. **Don't touch what isn't yours.** Leave other containers, services, DNS
   records and firewall rules as they are. If something is in the way (a mail
   server on port 25, a web server on 443), report it and ask.
4. **Be repeatable.** Check before you create: an existing `poposta`
   container or volume means PoPosta is already installed (go to
   [Already installed?](#already-installed)). Never delete the `poposta`
   volume: it holds all mail.
5. **Report honestly.** Separate what you verified on the server from what
   only the outside world can confirm (DNS seen by others, mail delivered to
   Gmail, the user's browser). Never claim mail delivery without evidence.

## 1. Discover

Run these on the server and read the results. Use `sudo` where needed.

```bash
uname -m; cat /etc/os-release | head -3; nproc; free -h; df -h /
```

```bash
docker version --format '{{.Server.Version}}' 2>/dev/null || echo "no docker"
```

```bash
docker ps -a --filter name=poposta --format '{{.Names}} {{.Image}} {{.Status}}'; docker volume ls --filter name=poposta -q
```

```bash
sudo ss -ltnp | grep -E ':(25|80|443|3000)\b' || echo "ports 25, 80, 443, 3000 free"
```

```bash
ip -br addr; ip route | head -3
```

What you need: Linux on amd64 or arm64, 1 GB of memory or more, 10 GB of
free disk plus room for mail, and Docker. If Docker is missing, ask the user for
approval, then install it the way the distribution recommends (for example
`sudo apt-get install -y docker.io` on Debian and Ubuntu, or Docker's own
repository as described at https://docs.docker.com/engine/install/).

Then run the **preflight check**. It reads only and changes nothing. With
the mail hostname, if you already know it:

```bash
docker run --rm --network host ghcr.io/buzag/poposta:0.10 preflight --hostname mail.example.com --json
```

It checks memory, disk, free ports 25 and 443, outgoing port 25, the public
address (and NAT), the hostname's A/AAAA records against this server, the
reverse DNS, and whether the domain already receives mail elsewhere. Exit
code 0: ready; 1: warnings to discuss with the user; 2: something must be
fixed first. Each result that isn't ok has a `fix`.

Two findings stop the installation until they are solved:

- **Outgoing port 25 blocked.** The hosting provider must unblock it (many do
  on request). Without it PoPosta can't deliver mail.
- **Port 25 or 443 taken** by another service. Don't stop it without the
  user's approval. For an existing reverse proxy on 443, see
  [configure.md, Behind a reverse proxy](https://poposta.com/configure.md#behind-a-reverse-proxy).

## 2. Ask the user only what you can't find out

Ask in one message, with your suggestions filled in:

| Question | Why | Default to suggest |
| --- | --- | --- |
| Mail domain(s), e.g. `example.com` | PoPosta receives **all** mail for each domain it serves. | From the user's request. |
| Server name, e.g. `mail.example.com` | Web address, mail server name, certificate. | `mail.<domain>` |
| Who may open the web app: **public** (anyone on the internet, after sign-in) or **private** (only a LAN or VPN such as NetBird or Tailscale)? | See [step 5](#5-start-poposta). Mail itself always stays public. | Public, unless the user mentions a VPN. |
| Sign-in provider: which OpenID Connect provider (Zitadel, Keycloak, Authentik, Google…)? Do they have one? | PoPosta has no passwords of its own. | Ask; it can be set up after the installation. |
| Can you change DNS (an API token stored on a machine you can use), or will they do it by hand? | Records for step 4 and 6. | By hand. |
| Their admin email address | To check sign-in and to invite them. | — |

If preflight showed that the domain already receives mail elsewhere (Google,
Microsoft, another server), say so plainly: moving the MX record moves all
of the domain's mail to PoPosta. Offer a subdomain (`team.example.com`) or
another domain for trying PoPosta first.

## 3. Present the plan and get approval

Before changing anything, show a short plan, for example:

```text
1. Open TCP ports 25 and 443 in the server firewall (ufw) — currently closed.
2. DNS: A record mail.example.com → 203.0.113.10 (you, at your DNS provider).
3. Reverse DNS of 203.0.113.10 → mail.example.com (you, at the hosting provider).
4. Start PoPosta 0.10 (Docker container "poposta", volume "poposta"), public web app.
5. DNS records for example.com (MX, SPF, DKIM, DMARC; MTA-STS, TLS-RPT optional).
6. Verify; you sign in with your provider and become the admin.
Nothing else on the server changes.
```

## 4. Name, reverse DNS and firewall

**A record.** `mail.example.com` → the server's public IPv4 address. Add an
AAAA record only if the server has a public IPv6 address. With DNS API
access, create only this record. Otherwise give the user the exact record.

**Reverse DNS (PTR).** Set at the **hosting provider**, not the DNS provider:
the server's IP address → `mail.example.com`. Usually a field in the
provider's control panel; some providers need a support ticket. You can't
set it from the server. Mail from a server without matching reverse DNS is
often rejected. Tell the user exactly what to enter.

**Firewall.** Ports 25 and 443 must be reachable from the internet (both for
public and private web app: see step 5). Check the server firewall (`ufw
status`, `firewall-cmd --list-all`, `nft list ruleset`) and the provider's
cloud firewall (security groups: only the user can see those). With
approval, open only 25/tcp and 443/tcp. Never close SSH or the VPN the user
connects with.

Wait until the A record is visible, then run preflight again with
`--hostname`:

```bash
dig +short mail.example.com A
```

## 5. Start PoPosta

**Public web app** (the usual choice):

```bash
docker run -d --name poposta --restart unless-stopped \
  -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com \
  ghcr.io/buzag/poposta:0.10
```

**Private web app**: the same, plus `POPOSTA_WEB_ALLOW` with the networks
that may open it:

```bash
docker run -d --name poposta --restart unless-stopped \
  -p 443:443 -p 25:25 -v poposta:/data \
  -e POPOSTA_PUBLIC_URL=https://mail.example.com \
  -e POPOSTA_WEB_ALLOW=vpn \
  ghcr.io/buzag/poposta:0.10
```

- `vpn` means 100.64.0.0/10, the range NetBird and Tailscale use (plus
  Tailscale's IPv6 range). For a LAN, give its real range, for example
  `192.168.1.0/24`; several entries are separated by commas. Prefer exact
  ranges to the broad `lan` alias: with `-p`, Docker hands IPv6 connections
  over from its own gateway (172.17.0.1), and `lan` would include it.
  PoPosta warns about that in its log and in `doctor`.
- Port 443 stays open to the internet even in private mode: Let's Encrypt
  checks it to issue the certificate, and other mail servers read the
  MTA-STS policy there. Everyone else gets a plain *403 Not available from
  this network* and sees nothing of the app. Mail (port 25) is public in
  both modes.
- The people on the VPN must reach the server under its public name: their
  DNS must resolve `mail.example.com` to the server's **VPN or LAN address**
  (split DNS in the VPN, a local DNS server, or a hosts entry), so that they
  connect from inside the allowed network. Through the public address they
  would be refused.
- Behind a reverse proxy, also set `POPOSTA_TRUSTED_PROXIES`: see
  [configure.md](https://poposta.com/configure.md#behind-a-reverse-proxy).

The first start takes about a minute (database, mail server, certificate).
Follow it:

```bash
docker logs -f poposta
```

Ready when the log shows `PoPosta listening on https://mail.example.com`
and a `certificate` line without a warning. A Let's Encrypt warning there
means the A record or port 443 isn't right yet. PoPosta keeps retrying, so
fix and wait; don't restart in a loop (Let's Encrypt limits retries).

## 6. Publish the domain's mail records

```bash
docker exec poposta poposta-server dns-records --json
```

This prints the records for each mail domain, marked `required` (MX, SPF,
DKIM, DMARC) or optional (MTA-STS, TLS reports, mail client
autoconfiguration). Values contain public keys only, so they are safe to
show. Publish the required ones (with DNS API access, after approval;
otherwise give the user the plain-text output, without `--json`: it is a
zone file that DNS providers such as Cloudflare or Hostinger can import, the
same as **Download zone file** on the admin page). Keep existing unrelated
records. If the domain already has an SPF or DMARC record, replace that one
record instead of adding a second: two SPF or DMARC records break both.

For MTA-STS also add a CNAME `mta-sts.example.com` → `mail.example.com` and
restart the container once (`docker restart poposta`): PoPosta adds that name
to its certificate.

## 7. First sign-in: hand over to the user

PoPosta starts in **setup mode**: no sign-in provider yet, and the first
person who signs in with the provider becomes the admin. It leaves two
secrets in the volume, readable only by root, and **not** in the log:

- the **setup link**: `/data/poposta/setup-link.txt` (signs in as a
  temporary *setup admin*; works until the first real sign-in);
- the **first admin key**: `/data/poposta/first-admin-key.txt` (an API and
  MCP key with full admin rights; the first admin takes it over).

The sign-in provider must be set up by a person in a browser. Tell the user:

1. On the server, run `docker exec poposta cat /data/poposta/setup-link.txt`
   and open the link.
2. In their provider, create an OpenID Connect app of type *Web* with the
   redirect URI `https://mail.example.com/auth/callback`. Their own account
   there needs a verified email address.
3. In PoPosta: **Admin → System settings → Sign-in provider**, enter the
   issuer URL, client ID and secret, press **Save and test sign-in**, and sign
   in with their own account. They are now the admin; the setup link stops
   working.

If the user wants you to configure PoPosta for them (domains, mailboxes,
invitations), connect yourself to its MCP server with the admin key,
without displaying it. For Claude Code, run on the user's machine (the
`$(…)` runs over SSH; nothing is printed):

```bash
claude mcp add --transport http poposta-admin https://mail.example.com/mcp \
  --header "Authorization: Bearer $(ssh root@server docker exec poposta cat /data/poposta/first-admin-key.txt)"
```

Then use its tools (`list_domains`, `add_domain`, `create_mailbox`,
`add_members`…): see [configure.md](https://poposta.com/configure.md). In
private mode, `/mcp` too answers only to the allowed networks.

## 8. Verify

```bash
docker exec poposta poposta-server doctor --json
```

`doctor` checks the database, mail server, disk, outgoing queue, backups,
incoming port 25, outgoing port 25, the sign-in provider, the web access
mode, HTTPS as seen from the server, every domain's DNS records (MX, SPF,
DKIM, DMARC, MTA-STS, TLS-RPT, A and PTR) and spam blocklists. Exit code 0:
fine; 1: warnings; 2: problems. DNS changes can take up to an hour to show;
`--no-dns` skips those checks.

Also verify, and report which of these you could and couldn't check:

| Check | How | Who can confirm |
| --- | --- | --- |
| Web app answers | `curl -sS -o /dev/null -w '%{http_code}\n' https://mail.example.com/healthz` → `200` | You |
| Private mode refuses the public | From a machine outside the allowed networks: `curl -s -o /dev/null -w '%{http_code}\n' https://mail.example.com/` → `403`; `/healthz` and `/.well-known/mta-sts.txt` (if set up) → `200` | You, if you have such a machine; else the user (phone off Wi-Fi and VPN) |
| Private mode lets the allowed in | From the VPN or LAN: the same URL → `200` | The user |
| Survives a restart | `docker restart poposta`, wait, `doctor` again | You |
| Incoming mail | Ask the user to send a mail from Gmail or similar to an address on the domain, then check the mailbox in the web app | The user |
| Outgoing mail | The user sends a reply from PoPosta to Gmail; it should arrive in the inbox, not spam ("show original": SPF, DKIM, DMARC pass) | The user |

## 9. Final report

Give the user, without any secret:

- the address (`https://mail.example.com`), the mode (public, or private and
  for which networks) and the PoPosta version
  (`docker exec poposta poposta-server --version`);
- what you changed (firewall, DNS, packages) and what you didn't touch;
- what was verified, and what is still open, with who must do it (PTR,
  provider firewall, DNS propagation, the first sign-in, a mail test);
- where the secrets are and that they should read and store them themselves:
  `/data/poposta/first-admin-key.txt` (store it in a password manager, then
  delete the file), and the generated internal passwords in
  `/data/secrets.env` (`docker cp poposta:/data/secrets.env .` to keep a copy
  away from the server; restores need it);
- next steps: set up backups ([backup.md](https://poposta.com/backup.md)),
  create mailboxes and invite people
  ([configure.md](https://poposta.com/configure.md)), upgrades
  ([upgrade.md](https://poposta.com/upgrade.md)).

## Already installed?

Don't run a second container and never remove the volume. Check what is
there:

```bash
docker exec poposta poposta-server --version
```

```bash
docker exec poposta poposta-server doctor
```

Then fix what `doctor` reports ([troubleshoot.md](https://poposta.com/troubleshoot.md)),
or upgrade ([upgrade.md](https://poposta.com/upgrade.md)). To change a
setting such as `POPOSTA_WEB_ALLOW`, recreate the container with the same
volume and the changed `docker run` command: `docker rm -f poposta`, then
`docker run …` again. The data stays in the volume.

## Lost the setup link or admin access?

- Setup mode, link lost: `docker restart poposta` writes a new
  `/data/poposta/setup-link.txt`.
- No admin can sign in: `docker exec poposta poposta-server sign-in-link`
  prints a one-time link (15 minutes) that signs in as the setup admin. It is
  a secret: let the user run it.
- A new admin key: `docker exec poposta poposta-server admin-key --email
  admin@example.com` (prints the key: let the user run it, or redirect it into
  a file).
