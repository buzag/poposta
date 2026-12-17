# Troubleshoot PoPosta

For AI agents and admins. Index: [llms.txt](https://poposta.com/llms.txt).
Start with the two commands below, then find the symptom.

```bash
docker exec poposta poposta-server doctor
```

```bash
docker logs --tail 200 poposta
```

`doctor` checks the database, mail server, disk, queue, backups, ports 25
in and out, sign-in, web access, HTTPS and every domain's DNS and blocklist
status, and says what to do about each problem (`--json` for machines; exit
code 0 ok, 1 warnings, 2 problems). The log contains no passwords or keys, so
it is safe to read and quote; still, shorten it to the relevant lines.

Don't restart the container in a loop while diagnosing: certificate
requests count against Let's Encrypt's limits.

## The container doesn't start or keeps restarting

| Log says | Do |
| --- | --- |
| `Error: Permission denied (os error 13)` right after *restarting Stalwart to free port 443* | The 0.3 image could not create its certificate folder. Upgrade to 0.4 ([upgrade.md](https://poposta.com/upgrade.md)). |
| `POPOSTA_WEB_ALLOW: … is not an IP address or range` | Fix the value: addresses, CIDR ranges, `lan`, `vpn`, `localhost`, separated by commas. |
| `address already in use` | Another service holds 25 or 443: `sudo ss -ltnp 'sport = :25'` (or `:443`). |
| `could not create the Stalwart service account` | The bundled mail server didn't come up: the lines above it say why (often a full disk). |
| `upgrading Postgres 17 to 18 needs about … MB free in /data` | Free that much space (see [Disk filling up](#disk-filling-up)) and start again, or keep running the 0.4 image. Nothing was changed. |
| `upgrading the database from Postgres 17 to 18 failed; it is unchanged` | Start the 0.4 image again to keep running; report the log and `/data/postgres-upgrade-failed/` ([upgrade.md](https://poposta.com/upgrade.md#upgrading-from-04-to-05)). |
| `the database in /data/postgres is from Postgres …, newer than this image's` | You started an older image after the database was upgraded: run the newer image again, or go back as [upgrade.md](https://poposta.com/upgrade.md#upgrading-from-04-to-05) describes. |
| `database files are incompatible with server`, then `Postgres did not start` | A 0.4 or older image on a database already upgraded to Postgres 18: run the newer image again, or go back as [upgrade.md](https://poposta.com/upgrade.md#upgrading-from-04-to-05) describes. |
| `migration … was previously applied but is missing in the resolved migrations` | You started an older image on a newer database: run the newer image again, or restore the backup from before the upgrade ([upgrade.md](https://poposta.com/upgrade.md#if-the-upgrade-goes-wrong)). |

## No HTTPS certificate

The log's `certificate` lines say what Let's Encrypt answered. Check:

1. `dig +short mail.example.com` (from outside) returns this server's public
   address, and an AAAA record, if there is one, too.
2. Port 443 is open from the internet: the server firewall and the
   provider's cloud firewall. Private web mode is fine: the certificate check
   happens before PoPosta's access check.
3. Nothing in front terminates TLS (a proxy or a CDN such as Cloudflare's
   orange cloud): then use `POPOSTA_TLS=off` behind that proxy.
4. Web app and mail server under different names: `the mail server's name …
   does not point to the same address` means the certificate leaves the mail
   name out. Fix its A record and `docker restart poposta`.
5. To experiment without hitting the limits: `-e POPOSTA_ACME_STAGING=true`
   (browsers will distrust that certificate).

## A server with a private certificate is refused

`UnknownIssuer` in a backup or sign-in provider error means that server's
certificate comes from a certificate authority PoPosta doesn't know. Set
`POPOSTA_EXTRA_CA_FILE`:
[configure.md](https://poposta.com/configure.md#a-private-certificate-authority).
When the container stops at start with an error that names this setting, the
file is missing, unreadable or not a PEM certificate.

## No mail arrives

1. `doctor`: the MX record and `Incoming mail (port 25)`.
2. Port 25 open in the server firewall and at the provider.
3. Send from an outside address and watch: `docker logs -f poposta | grep -i smtp`.
4. The address exists: a mailbox or an alias on a domain PoPosta serves.

Mail sent while the server was down is retried by the sender for days: it
arrives once the server is reachable.

## Mail is rejected or lands in spam

`doctor` checks the usual causes:

- **Outgoing port 25** blocked by the provider: nothing gets out, and the
  outgoing queue grows. Ask the provider to unblock it.
- **Reverse DNS (PTR)** missing or not the mail hostname: set it at the
  hosting provider.
- **SPF, DKIM, DMARC** missing or wrong: publish the records from
  `poposta-server dns-records`. Only one SPF and one DMARC record per domain.
- **Blocklists**: the server's address or domain is listed: follow the
  list's removal procedure. A new server on a previously abused address can
  take a while to build a reputation.

Ask the user for the bounce message, or the "show original" view of a mail
received at Gmail (SPF, DKIM and DMARC results).

## Nobody can sign in

| Symptom | Do |
| --- | --- |
| Provider shows a redirect URI error | Its app must allow exactly `https://<server>/auth/callback`. |
| "Not available from this network." | Private web mode: the visitor isn't in `POPOSTA_WEB_ALLOW`. On the VPN, the name must resolve to the server's VPN address ([configure.md](https://poposta.com/configure.md#private-web-mode)). |
| Signed in, but sees no mailbox | They need an invitation to a mailbox, for the email address their provider reports as verified. |
| Provider down or settings broken | `docker exec poposta poposta-server sign-in-link` (the user runs it: it prints a secret) signs in an admin for 15 minutes to fix it in Admin → System settings. Or start with `POPOSTA_AUTH_FROM_ENV=true` and `OIDC_*`. |
| Setup mode, setup link lost | `docker restart poposta` writes a new one to `/data/poposta/setup-link.txt`. |

## Disk filling up

`doctor` shows the free space and, after a day of samples, when the disk
will be full at the current rate. Mail lives in Postgres in `/data`. Common
other causes: the database copy kept after the Postgres upgrade
(`/data/postgres-17`, shown by `doctor`; delete it once all works, see
[upgrade.md](https://poposta.com/upgrade.md#upgrading-from-04-to-05)), old Docker images (`docker image prune` after an upgrade, with
the user's approval), and logs. Moving to a bigger disk: volume archive and
restore ([backup.md](https://poposta.com/backup.md)).

## Reporting a bug

Open an issue at https://github.com/buzag/poposta/issues with the version
(`poposta-server --version`), the `doctor` output and the relevant log lines,
with addresses and names shortened if the user prefers. Never include
`/data/secrets.env`, keys or links from `/data/poposta/`.
