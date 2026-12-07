# AGENTS.md

Instructions for AI coding agents working on the PoPosta repository. To
*install or operate* a PoPosta server instead, start at
[docs/llms.txt](docs/llms.txt) (published as https://poposta.com/llms.txt).

## What this is

PoPosta is a self-hosted shared-mailbox (group email) server: a Rust web app
on top of the Stalwart mail server, shipped as one Docker image with
Postgres. Source-available under FSL-1.1-ALv2 ([LICENSE](LICENSE)).

```
crates/api-types/  request/response types shared by server and web
crates/core/       search parsing, reply recipients, signatures (pure logic)
crates/stalwart/   JMAP and management client for Stalwart
crates/server/     Axum: /api/v1, live updates, /mcp, OIDC, background jobs, CLI
crates/web/        Leptos 0.8 app (server-rendered, hydrated as WASM)
crates/server/migrations/  sqlx migrations, numbered NNNN_name.sql, forward only
deploy/docker/     entrypoint of the all-in-one image (Dockerfile at the top)
deploy/dev/        dev VM: compose, builder image, run.sh, cargo.sh
docs/              poposta.com (GitHub Pages), including the agent docs (*.md, llms.txt)
```

More: [DEVELOPMENT.md](DEVELOPMENT.md) (dev environment),
[RELEASING.md](RELEASING.md) (branches, versions, images),
[FEATURES.md](FEATURES.md) (what users can do).

## Build and test

Everything builds in Docker (`poposta-builder` image); nothing is installed
on the developer's laptop. On the dev VM:

```bash
./deploy/dev/cargo.sh cargo test --workspace --exclude poposta-web
```

```bash
./deploy/dev/cargo.sh cargo check -p poposta-web --features hydrate --target wasm32-unknown-unknown
```

```bash
cd deploy/dev && ./run.sh release
```

CI runs the tests and the hydrate check (`.github/workflows/check.yml`) and
`python3 tools/check-docs.py` (`docs.yml`) on every push to `dev`.

## Rules

- **Branches:** work on `dev`. `main` moves only when a release is cut
  (see RELEASING.md); every push to `main` builds the public `edge` image.
- **Migrations:** add a new file with the next number; never edit or rename
  an applied one. Check the highest number on the branch first (parallel
  work can collide).
- **Secrets:** never log or print passwords, keys, tokens or sign-in links
  in server output. Secrets for the admin go to files in
  `POPOSTA_STATE_DIR` (see `crates/server/src/ops.rs`). Never commit `.env`
  files.
- **Operator commands** (`doctor`, `preflight`, `dns-records`, `audit`, `upgrade-check` in
  `crates/server/src/ops.rs`) only read, take `--json`, and exit 0/1/2 for
  ok/warnings/problems. New checks go there or into `health.rs`.
- **Docs follow the code:** a change to settings, CLI commands, ports or the
  install flow updates INSTALL.md and the matching page in `docs/`
  (`install.md`, `configure.md`, `security.md`, `upgrade.md`, `backup.md`,
  `troubleshoot.md`). `tools/check-docs.py` fails when a doc mentions a
  `poposta-server` command or `POPOSTA_*` setting the code doesn't have, or
  links to a missing file.
- **Style:** plain-language UI and log text; comments say why. Keep changes
  small and in the existing style; no new dependencies without need.
- **Servers:** the dev VM (`deploy/dev`, mail.aazta.com) handles real
  mail for its test domain: don't run `./run.sh seed` there, don't change
  its firewall, and back up before risky tests. mail.poposta.com is
  production: no builds or experiments there.
