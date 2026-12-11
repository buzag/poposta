# Releasing PoPosta

Versions follow [SemVer](https://semver.org): `MAJOR.MINOR.PATCH`. Before 1.0
a minor version may break things; the release notes say how to upgrade.

## Branches

- **`dev`** is where work happens: commit and push there as often as you
  like. `.github/workflows/check.yml` compiles and tests every push and every
  pull request into `dev`, but builds no images, so users see nothing.
  Test on the dev VM (`deploy/dev/run.sh release`).
- **`main`** only moves when a version is published: merge `dev`, set the
  version, tag. Every push to `main` builds `edge`, so don't push work in
  progress there.

## What gets built

`.github/workflows/release.yml` builds both architectures natively
(linux/amd64 and linux/arm64) and publishes to the GitHub Container
Registry:

| Trigger | Image tags | GitHub Release |
| --- | --- | --- |
| push to `main` | `edge`, `sha-<commit>` (GHCR only) | – |
| tag `v0.4.2` | `0.4.2`, `0.4`, `latest` (from 1.0 on also `1`; no `0`) | yes |
| tag `v0.5.0-rc.1` | `0.5.0-rc.1` only | pre-release |
| Actions → Release → Run workflow on a branch | `<branch>` | – |

Each release has a tarball per architecture with SHA256SUMS:
`poposta-v0.4.2-linux-x86_64.tar.gz` and `…-aarch64.tar.gz`, each holding
`poposta-server`, `site/`, an example env file, a systemd unit, `INSTALL.md`
and `DISASTER-RECOVERY.md`. The binary is built on Debian 12 (glibc 2.36).

`poposta-server --version` prints the version and the git commit, and the
server logs both when it starts.

## Cutting a release

1. Make sure `dev` is green (Actions → Check) and deployed on the live
   server, then bring it to `main`:
   ```bash
   git checkout main && git merge --ff-only dev
   ```
2. Set the version in `Cargo.toml` (`[workspace.package] version`), then let
   Cargo update the lock file and commit:
   ```bash
   cargo update --workspace   # on the dev VM: deploy/dev/cargo.sh cargo update --workspace
   git commit -am "Release 0.4.2"
   ```
3. Tag and push, then bring `dev` up to the release commit. The workflow
   refuses a tag that doesn't match `Cargo.toml`.
   ```bash
   git tag -a v0.4.2 -m "PoPosta 0.4.2"
   git push origin main v0.4.2
   git checkout dev && git merge --ff-only main && git push origin dev
   ```
4. Watch Actions → Release (about 20–30 minutes on a cold cache). The release
   notes are generated from the merged commits; edit them on GitHub to add
   upgrade notes (new migrations, settings, Stalwart version).

If a tag build fails, fix it on `main`, delete the tag
(`git push origin :v0.4.2 && git tag -d v0.4.2`) and tag again. Once a
release is published, don't move its tag: make a new patch release.

## Rebuilds

Every Monday `.github/workflows/image-scan.yml` scans the latest release
image with Trivy. When Debian has fixes for high or critical findings in its
packages, or the base image (`postgres:18-trixie`: Postgres bug-fix releases,
Debian updates) is newer than the release image, it starts the Release workflow on that release's tag with
`rebuild=true`: the same code is built again with that day's Debian updates
and pushed under the same tags (`0.5.2`, `0.5`, `latest`), and a line under
"Image rebuilds" in the release notes says when and why. No new
version, no new tarballs. A rebuild runs the workflow and Dockerfile as they
are at the tag, so this works for releases from 0.5.2 on.

Running servers don't pull by themselves: the scan also opens a GitHub issue
("Image 0.6 rebuilt …: pull it on your servers"), which GitHub emails. Close
it once every server runs the new image.

Findings a rebuild can't fix (in a program the image ships) show as warnings
in the scan's run: those need a new patch release. To rebuild by hand: Actions
→ Image scan → Run workflow with "Rebuild even if nothing fixable is found",
or Actions → Release → Run workflow on the tag with `rebuild` ticked.

Every build installs the Debian updates of its day (`APT_REFRESH` in the
Dockerfile), so a new release is never behind either.

## Stalwart

The image pins Stalwart with `ARG STALWART_VERSION` in the `Dockerfile`; the
release notes name it. Change it in its own release after testing the
upgrade on the dev VM, and keep `deploy/dev/compose.yaml` on the same version.

## First release only

The package `ghcr.io/buzag/poposta` appears after the first run. Open it on
GitHub (profile → Packages → poposta → Package settings) and check that it is
**public** and linked to this repository; otherwise `docker pull` needs a
login.

## Docker Hub

With the repository secret `DOCKERHUB_TOKEN` (a Docker Hub access token of
the `poposta` account, Read & Write), the `image` job also copies every
image to `docker.io/poposta/poposta` with the same tags. Without the secret
that step is skipped.

The `release` job also replaces the repository's overview on Docker Hub
with `deploy/docker/DOCKERHUB.md`, and the one-line description with
`SHORT` in the step. Categories are set by hand on Docker Hub, once. Docker Hub allows that only to a token
with the **Read, Write, Delete** scope; with a Read & Write token the step
fails (without failing the release) and the file has to be pasted into the
overview by hand.

## Security checks

All of these run without anyone starting them. GitHub runs scheduled
workflows only from `main`, so a change to one counts once it is on `main`
(workflow-only changes there build no image).

| Check | When | What a finding means |
| --- | --- | --- |
| `image-scan.yml` (Trivy) | Mondays | Debian fixes: rebuilt by itself, plus an issue. A program we ship: a warning, needs a patch release. |
| `audit.yml` (cargo-audit, RustSec) | Mondays and on each Cargo.lock change | Failed run (GitHub emails it): update the crate and release, or add it to `.cargo/audit.toml` with the reason. |
| CodeQL (GitHub default setup) | Every push to `main` | Security → Code scanning: fix it, or dismiss it with the reason. |
| Dependabot alerts | When an advisory is published | Security → Dependabot. Automatic update PRs stay off on purpose: updates go in by hand on `dev`. |
| Secret scanning, push protection | Every push | A pushed secret is blocked or reported. |

Docker Hub's own scan lists every severity, including findings with no fix
yet, so it shows more than these checks act on.

