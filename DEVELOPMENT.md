# Developing PoPosta

How the code is laid out, the dev environment, and the tests. Pull requests
are welcome: see [Contributing](README.md#contributing).

## Code layout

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

## Dev environment

Everything builds and runs in Docker on a Linux VM (here a Flatcar VM,
`mail.aazta.com`: public like a normal install, with real mail for
aazta.com); nothing needs to be installed on your laptop. The examples
below with `poposta.netbird.local` (Dex, Mailpit) are for a VPN-only dev VM.

```bash
ssh core@mail.aazta.com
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
