# Releasing PoPosta

Versions follow [SemVer](https://semver.org): `MAJOR.MINOR.PATCH`. Before 1.0
a minor version may break things; the release notes say how to upgrade.

## What gets built

`.github/workflows/release.yml` builds both architectures natively
(linux/amd64 and linux/arm64) and publishes to the GitHub Container
Registry:

| Trigger | Image tags | GitHub Release |
| --- | --- | --- |
| push to `main` | `edge`, `sha-<commit>` | – |
| tag `v0.4.2` | `0.4.2`, `0.4`, `latest` (from 1.0 on also `1`) | yes |
| tag `v0.5.0-rc.1` | `0.5.0-rc.1` only | pre-release |
| Actions → Release → Run workflow on a branch | `<branch>` | – |

Each release has a tarball per architecture with SHA256SUMS:
`poposta-v0.4.2-linux-x86_64.tar.gz` and `…-aarch64.tar.gz`, each holding
`poposta-server`, `site/`, an example env file, a systemd unit, `INSTALL.md`
and `DISASTER-RECOVERY.md`. The binary is built on Debian 12 (glibc 2.36).

`poposta-server --version` prints the version and the git commit, and the
server logs both when it starts.

## Cutting a release

1. Make sure `main` is green and deployed somewhere you use (the live server).
2. Set the version in `Cargo.toml` (`[workspace.package] version`), then let
   Cargo update the lock file and commit:
   ```bash
   cargo update --workspace   # on the dev VM: deploy/dev/cargo.sh cargo update --workspace
   git commit -am "Release 0.4.2"
   ```
3. Tag and push. The workflow refuses a tag that doesn't match `Cargo.toml`.
   ```bash
   git tag -a v0.4.2 -m "PoPosta 0.4.2"
   git push origin main v0.4.2
   ```
4. Watch Actions → Release (about 20–30 minutes on a cold cache). The release
   notes are generated from the merged commits; edit them on GitHub to add
   upgrade notes (new migrations, settings, Stalwart version).

If a tag build fails, fix it on `main`, delete the tag
(`git push origin :v0.4.2 && git tag -d v0.4.2`) and tag again. Once a
release is published, don't move its tag: make a new patch release.

## Stalwart

The image pins Stalwart with `ARG STALWART_VERSION` in the `Dockerfile`; the
release notes name it. Change it in its own release after testing the
upgrade on the dev VM, and keep `deploy/dev/compose.yaml` on the same version.

## First release only

The package `ghcr.io/buzag/poposta` appears after the first run. Open it on
GitHub (profile → Packages → poposta → Package settings) and check that it is
**public** and linked to this repository; otherwise `docker pull` needs a
login.

## Docker Hub (optional)

To publish to Docker Hub as well, add repository secrets `DOCKERHUB_USERNAME`
and `DOCKERHUB_TOKEN`; in the `image` job, add a second `docker/login-action`
step for Docker Hub and the Docker Hub name (e.g. `poposta/poposta`) to its
`images:`. `docker buildx imagetools create` copies the GHCR images there with
the same tags.
