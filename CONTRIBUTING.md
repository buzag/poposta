# Contributing to PoPosta

Thanks for helping. Bug fixes, docs, translations of confusing text into
plain language, and features are all welcome. This page says how to get a
change in.

## Before you start

- **Small fixes** (a bug, a typo, a confusing message): just open a pull
  request.
- **Anything bigger** (a feature, a new setting, a new dependency, a change
  to the database or the API): open an issue first and describe what you
  want to do and why. It saves you work if the idea needs a different shape.
- **Security problems:** never in a public issue or pull request. Report
  them privately, see [SECURITY.md](SECURITY.md).

## Getting the code running

Everything builds in Docker; you don't need Rust on your machine. A Linux
machine or VM with Docker is enough (macOS with Docker Desktop works too,
just slower).

```bash
git clone https://github.com/buzag/poposta.git && cd poposta
git checkout dev
docker build -t poposta-builder -f deploy/dev/builder.Dockerfile deploy/dev
```

Run cargo inside that image:

```bash
docker run --rm -v "$PWD:/work" -v poposta-cargo:/usr/local/cargo/registry -v poposta-target:/work/target -w /work poposta-builder cargo test --workspace --exclude poposta-web
```

```bash
docker run --rm -v "$PWD:/work" -v poposta-cargo:/usr/local/cargo/registry -v poposta-target:/work/target -w /work poposta-builder cargo check -p poposta-web --features hydrate --target wasm32-unknown-unknown
```

To try the whole thing, build the all-in-one image and start it as in
[INSTALL.md](INSTALL.md):

```bash
docker build -t poposta:dev .
```

For a full dev setup with a test sign-in provider (Dex) and a fake outside
world for mail (Mailpit), see [DEVELOPMENT.md](DEVELOPMENT.md). Use a test
domain there, never a server that handles real mail: `./run.sh seed` fills
the database with sample mailboxes and mail.

## Making the change

- **Branch from `dev`** and send the pull request **into `dev`**. `main`
  only moves when a release is cut ([RELEASING.md](RELEASING.md)).
- **Keep it small and in the existing style.** One topic per pull request.
  No new dependencies unless there is no reasonable way around them; say why
  in the pull request.
- **Plain language** in everything users read: UI text, log lines, error
  messages, docs. Say what happened and what to do, without jargon.
- **Comments say why**, not what the code does.
- **Database changes:** add a new migration in `crates/server/migrations/`
  with the next number (`NNNN_name.sql`). Never edit or rename one that is
  already there; check the highest number on `dev` right before you open
  the pull request.
- **Docs follow the code:** a new or changed setting, CLI command, port or
  install step also updates [INSTALL.md](INSTALL.md) and the matching page
  in `docs/` (`install.md`, `configure.md`, `security.md`, `upgrade.md`,
  `backup.md`, `troubleshoot.md`). `python3 tools/check-docs.py` checks the
  basics. New things users can do go into [FEATURES.md](FEATURES.md).
- **Secrets:** never print passwords, keys, tokens or sign-in links to the
  log. Never commit `.env` files or real addresses and credentials.
- **Tests:** add a unit test for logic you add or fix (parsing, permissions,
  limits); the existing `#[cfg(test)]` modules show the style.

Using an AI coding assistant is fine. [AGENTS.md](AGENTS.md) holds the same
rules in a form assistants read; you stay responsible for what you submit,
so read and test it yourself.

## The pull request

- Say what it changes and why, and how you tested it (commands, screenshots
  for UI changes).
- The checks must pass: GitHub Actions runs the tests and the WebAssembly
  check on every pull request into `dev`.
- Expect review comments; small follow-up commits are fine, they are
  squashed or kept as the change needs.

## License of contributions

PoPosta is source-available under the
[Functional Source License 1.1, Apache 2.0 Future License](LICENSE)
(`crates/api-types` under MIT or Apache-2.0). By opening a pull request you
confirm that you wrote the contribution or have the right to submit it, and
you agree that it is licensed under the license of the files it changes,
and that the maintainer may also distribute it under PoPosta's commercial
license and under the Apache License 2.0 when a release becomes available
under it.

Add a `Signed-off-by: Your Name <you@example.com>` line to your commits
(`git commit -s`) to confirm this
([Developer Certificate of Origin](https://developercertificate.org)).
