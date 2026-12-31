#!/usr/bin/env python3
"""Keeps the docs honest. Fails when a doc

- names a `poposta-server <command>` the server doesn't have,
- names a POPOSTA_* setting the code never reads,
- links to a file of this repository (relative, https://poposta.com/…,
  or github.com/buzag/poposta/blob/main/…) that doesn't exist, or to a
  heading (#anchor) that isn't in it.

Run from anywhere: python3 tools/check-docs.py
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
DOCS = sorted(
    [p for p in ROOT.glob("*.md")]
    + [p for p in (ROOT / "docs").glob("*.md")]
    + [ROOT / "docs" / "llms.txt", ROOT / "deploy" / "DISASTER-RECOVERY.md", ROOT / "deploy" / "release" / "INSTALL.md"]
)
errors = []


def code_text():
    parts = []
    for p in list((ROOT / "crates").rglob("*.rs")) + list((ROOT / "deploy").rglob("*.sh")) + [ROOT / "Dockerfile"]:
        if "target" not in p.parts:
            parts.append(p.read_text(errors="replace"))
    return "\n".join(parts)


CODE = code_text()
MAIN = (ROOT / "crates/server/src/main.rs").read_text()

# Commands main.rs dispatches: `Some("x")`, `cmd == "x"`, `"x" | "y"` in the report list, and the stalwart-* setup commands.
commands = set(re.findall(r'Some\("([a-z][a-z-]+)"\)', MAIN))
commands |= set(re.findall(r'cmd == "([a-z-]+)"', MAIN))
commands |= set(re.findall(r'"([a-z-]+)"', re.search(r"matches!\(cmd, ([^)]*)\)", MAIN).group(1)))
commands |= {"--version", "--help", "version", "seed"}
setup = (ROOT / "crates/server/src/setup.rs").read_text()
commands |= set(re.findall(r'"(stalwart-[a-z-]+)"', setup))


def slug(heading):
    h = re.sub(r"[`*_]", "", heading.strip().lower())
    h = re.sub(r"[^\w\- ]", "", h)
    return h.replace(" ", "-")


def anchors(path):
    out = set()
    for line in path.read_text(errors="replace").splitlines():
        m = re.match(r"^#{1,6}\s+(.*)", line)
        if m:
            out.add(slug(m.group(1)))
    return out


def target_file(doc, link):
    """The repository file a link points to, or None for outside links."""
    m = re.match(r"https://poposta\.com/([^#?]*)", link)
    if m:
        return ROOT / "docs" / (m.group(1) or "index.html")
    m = re.match(r"https://github\.com/buzag/poposta/blob/main/([^#?]+)", link)
    if m:
        return ROOT / m.group(1)
    if re.match(r"^[a-z]+:", link) or link.startswith("#"):
        return None
    return (doc.parent / link.split("#")[0]).resolve()


for doc in DOCS:
    if not doc.exists():
        errors.append(f"{doc.relative_to(ROOT)}: missing")
        continue
    text = doc.read_text(errors="replace")
    rel = doc.relative_to(ROOT)

    # Commands only count in code: fenced blocks and `inline code`.
    code = "\n".join(re.findall(r"```.*?```", text, re.S) + re.findall(r"`[^`\n]+`", text))
    for cmd in re.findall(r"(?<!--entrypoint )poposta-server ((?:--)?[a-z][a-z-]*)", code):
        if cmd not in commands:
            errors.append(f"{rel}: unknown command `poposta-server {cmd}`")

    for var in sorted(set(re.findall(r"\bPOPOSTA_[A-Z0-9_]+", text))):
        # POPOSTA_<BOT>_KEY: the variable an AI client keeps a bot's key in, named after the bot.
        if re.fullmatch(r"POPOSTA_[A-Z0-9_]+_KEY", var):
            continue
        if var not in CODE:
            errors.append(f"{rel}: {var} is not read anywhere in the code")

    links = re.findall(r"\]\(([^)\s]+)\)", text) + re.findall(r"(?<![(\w])(https://poposta\.com/[^\s)>`'\"]+)", text)
    for link in links:
        link = link.rstrip(".,;:")
        f = target_file(doc, link)
        if f is None:
            if link.startswith("#") and slug(link[1:]) not in anchors(doc) and link[1:] not in anchors(doc):
                errors.append(f"{rel}: no heading for {link}")
            continue
        if f.is_dir():
            continue
        if not f.exists():
            errors.append(f"{rel}: link to missing file {link}")
            continue
        if "#" in link and f.suffix == ".md":
            a = link.split("#", 1)[1]
            if a not in anchors(f):
                errors.append(f"{rel}: {link}: no such heading in {f.relative_to(ROOT)}")

if errors:
    print("\n".join(errors))
    sys.exit(1)
print(f"docs ok: {len(DOCS)} files, commands known: {', '.join(sorted(commands))}")
