#!/usr/bin/env python3
"""Weekly health check for poposta.com mail.

Checks, in order:
  DNS         MX, A/PTR match, SPF, DMARC, the DKIM keys Stalwart signs with,
              MTA-STS / TLS reporting
  Blocklists  the mail server's IP and the domain, each list queried on its own
              nameservers (public resolvers like 1.1.1.1 get refused) and
              checked against its test entry first, so "clean" means clean
  DMARC       reports Cloudflare received for the domain (DMARC Management)
  Server      disk, containers, Stalwart version vs the latest release,
              SMTP banner and certificate, Postgres, error counts, mail queue,
              age of the newest backup

Runs on the Mac: standard library + dig + ssh, nothing to install. Secrets come
from ~/.config/poposta/secrets.env (override with POPOSTA_SECRETS); the server is
reached as core@poposta.netbird.local (override with POPOSTA_SSH).

Prints the report and saves it as Markdown to ~/.local/share/poposta/mail-health/
(override with POPOSTA_REPORT_DIR): <date>.md for each run, latest.md for the
last one. Exit code: 0 all OK, 1 warnings, 2 failures.

Usage: python3 tools/mail-health/check.py [--days 7]
"""

import argparse
import datetime as dt
import json
import os
import re
import subprocess
import sys
import urllib.request

DOMAIN = "poposta.com"
MX_HOST = "mail.poposta.com"
SSH = os.environ.get("POPOSTA_SSH", "core@poposta.netbird.local")
SECRETS = os.path.expanduser(os.environ.get("POPOSTA_SECRETS", "~/.config/poposta/secrets.env"))
REPORT_DIR = os.path.expanduser(os.environ.get("POPOSTA_REPORT_DIR", "~/.local/share/poposta/mail-health"))
RESOLVER = "1.1.1.1"
CONTAINERS = ["poposta-app", "poposta-stalwart-1", "poposta-postgres-1"]

# (zone, test name that must be listed). Test entries prove the list answered us.
IP_LISTS = [
    ("zen.spamhaus.org", "2.0.0.127"),
    ("bl.spamcop.net", "2.0.0.127"),
    ("b.barracudacentral.org", "2.0.0.127"),
    ("psbl.surriel.com", "2.0.0.127"),
    ("bl.mailspike.net", "2.0.0.127"),
    ("dnsbl-1.uceprotect.net", "2.0.0.127"),
]
DOMAIN_LISTS = [
    ("dbl.spamhaus.org", "dbltest.com"),
    ("multi.uribl.com", "test.uribl.com"),
    # SURBL is left out: it refuses public resolvers and its own servers don't answer us
]

OK, NOTE, WARN, FAIL = "ok", "note", "warn", "fail"
ICON = {OK: "✅", NOTE: "ℹ️", WARN: "⚠️", FAIL: "❌"}


class Report:
    def __init__(self):
        self.sections = []  # (title, [(status, check, detail)], extra_markdown)

    def section(self, title):
        rows = []
        self.sections.append([title, rows, ""])
        return rows

    def extra(self, md):
        self.sections[-1][2] += md

    def worst(self):
        order = [OK, NOTE, WARN, FAIL]
        return max((r[0] for _, rows, _ in self.sections for r in rows), key=order.index, default=OK)

    def counts(self):
        c = {}
        for _, rows, _ in self.sections:
            for r in rows:
                c[r[0]] = c.get(r[0], 0) + 1
        return c

    def markdown(self, started):
        c = self.counts()
        worst = self.worst()
        summary = {OK: "all checks passed", NOTE: "all checks passed"}.get(
            worst, ", ".join(f"{c[s]} {n}" for s, n in ((FAIL, "failed"), (WARN, "warnings")) if c.get(s)))
        out = [f"# {DOMAIN} mail health — {started:%Y-%m-%d %H:%M}", "",
               f"**{ICON[worst]} {summary}**", ""]
        for title, rows, extra in self.sections:
            out += [f"## {title}", "", "| | Check | Result |", "|---|---|---|"]
            out += [f"| {ICON[s]} | {chk} | {det.replace('|', '/')} |" for s, chk, det in rows]
            out.append("")
            if extra:
                out += [extra, ""]
        return "\n".join(out)


def run(cmd, inp=None, timeout=60):
    try:
        p = subprocess.run(cmd, input=inp, capture_output=True, text=True, timeout=timeout)
        return p.returncode, p.stdout, p.stderr
    except (subprocess.TimeoutExpired, FileNotFoundError) as e:
        return 1, "", str(e)


def dig(rtype, name, server=RESOLVER):
    _, out, _ = run(["dig", "+short", "+time=3", "+tries=2", rtype, name, f"@{server}"], timeout=20)
    return [l.strip() for l in out.splitlines() if l.strip() and not l.startswith(";")]


def txt(name):
    # dig +short prints TXT as quoted chunks: "abc" "def" -> abc def joined
    return ["".join(re.findall(r'"((?:[^"\\]|\\.)*)"', l)) for l in dig("TXT", name)]


def load_secrets():
    env = {}
    if os.path.exists(SECRETS):
        for line in open(SECRETS):
            m = re.match(r"\s*(?:export\s+)?([A-Z0-9_]+)=(.*)", line)
            if m:
                env[m[1]] = m[2].strip().strip("'\"")
    return env


def http_json(url, data=None, headers=None):
    req = urllib.request.Request(url, data=data, headers=headers or {})
    req.add_header("User-Agent", "poposta-mail-health")
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)


# ---------------------------------------------------------------- server ----

REMOTE = r"""
set +e
H=$1
echo "disk_pct=$(df --output=pcent / | tail -1 | tr -dc 0-9)"
echo "disk_avail=$(df -h --output=avail / | tail -1 | tr -d ' ')"
echo "mem_avail_mb=$(free -m | awk '/Mem:/{print $7}')"
echo "os=$(. /etc/os-release; echo "$NAME $VERSION")"
echo "uptime=$(uptime -p)"
echo "os_update=$(update_engine_client -status 2>/dev/null | sed -n 's/^CURRENT_OP=//p')"
docker ps -a --format 'container={{.Names}}|{{.State}}|{{.Status}}'
echo "stalwart_version=$(docker exec poposta-stalwart-1 stalwart --version 2>/dev/null | tr -d '\r' | tail -1)"
echo "stalwart_image=$(docker inspect -f '{{.Config.Image}}' poposta-stalwart-1 2>/dev/null)"
echo "smtp_banner=$(printf 'QUIT\r\n' | timeout 5 nc 127.0.0.1 25 2>/dev/null | head -1 | tr -d '\r')"
CERT=$(echo | timeout 8 openssl s_client -starttls smtp -connect 127.0.0.1:25 -servername mail.poposta.com 2>/dev/null)
echo "cert_end=$(echo "$CERT" | openssl x509 -noout -enddate 2>/dev/null | cut -d= -f2)"
echo "cert_subject=$(echo "$CERT" | openssl x509 -noout -subject 2>/dev/null | sed 's/^subject=//')"
echo "cert_issuer=$(echo "$CERT" | openssl x509 -noout -issuer 2>/dev/null | sed 's/^issuer=//')"
echo "pg_ok=$(docker exec poposta-postgres-1 sh -c 'psql -U "$POSTGRES_USER" -d "${POSTGRES_DB:-$POSTGRES_USER}" -tAc "select 1"' 2>/dev/null)"
echo "pg_panics=$(docker logs --since ${H}h poposta-postgres-1 2>&1 | grep -c PANIC)"
echo "pg_nospace=$(docker logs --since ${H}h poposta-postgres-1 2>&1 | grep -c 'No space left')"
echo "pg_last_panic=$(docker logs --since ${H}h poposta-postgres-1 2>&1 | grep PANIC | tail -1 | cut -c1-16)"
echo "stalwart_errors_24h=$(docker logs --since 24h poposta-stalwart-1 2>&1 | grep -c ' ERROR ')"
docker logs --since 24h poposta-stalwart-1 2>&1 | grep ' ERROR ' | sed -E 's/^[^ ]+ ERROR //; s/ (reason|details|causedBy|remoteIp|listenerId) = .*//' \
  | sort | uniq -c | sort -rn | head -5 | sed -E 's/^ *([0-9]+) /stalwart_error=\1|/'
if [ -x ~/stj.sh ]; then
  ~/stj.sh '[["x:QueuedMessage/query",{"accountId":"@AID@"},"q"],["x:DkimSignature/get",{"accountId":"@AID@","properties":["selector","stage","domainId"]},"d"],["x:Domain/get",{"accountId":"@AID@","properties":["name"]},"n"]]' \
  | jq -r '.methodResponses[] |
      if .[2]=="q" then "queue=\(.[1].ids|length)"
      elif .[2]=="d" then (.[1].list[] | "dkim=\(.selector)|\(.stage)|\(.domainId)")
      elif .[2]=="n" then (.[1].list[] | "domain=\(.id)|\(.name)")
      else "jmap_error=\(.[1]|tostring)" end' 2>/dev/null || echo "jmap_error=unreadable"
fi
NEWEST=$(ls -t ~/backups/*.gz ~/backups/*.sql 2>/dev/null | head -1)
if [ -n "$NEWEST" ]; then
  echo "backup_newest=$(basename "$NEWEST")"
  echo "backup_age_days=$(( ( $(date +%s) - $(stat -c %Y "$NEWEST") ) / 86400 ))"
fi
"""


def server_facts(hours):
    code, out, err = run(["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", SSH, "bash", "-s", str(hours)],
                         inp=REMOTE, timeout=120)
    facts = {"_multi": {}}
    for line in out.splitlines():
        if "=" not in line:
            continue
        k, v = line.split("=", 1)
        if k in ("container", "stalwart_error", "dkim", "domain"):
            facts["_multi"].setdefault(k, []).append(v)
        else:
            facts[k] = v
    if not out.strip():
        facts["_error"] = (err.strip().splitlines() or ["no output"])[-1]
    return facts


def check_server(rep, f, latest_stalwart):
    rows = rep.section("Server")
    if "_error" in f:
        rows.append((FAIL, "SSH to server", f["_error"]))
        return
    m = f["_multi"]

    pct = int(f.get("disk_pct") or 0)
    rows.append((FAIL if pct >= 90 else WARN if pct >= 80 else OK, "Disk",
                 f"{pct}% used, {f.get('disk_avail', '?')} free"))
    if f.get("pg_nospace", "0") != "0":
        rows.append((FAIL, "Disk ran full", f"Postgres logged 'No space left' {f['pg_nospace']}× in the period"))

    states = {c.split("|")[0]: c.split("|") for c in m.get("container", [])}
    for name in CONTAINERS:
        s = states.get(name)
        if not s:
            rows.append((FAIL, f"Container {name}", "missing"))
        elif s[1] != "running" or "unhealthy" in s[2]:
            rows.append((FAIL, f"Container {name}", f"{s[1]} — {s[2]}"))
        else:
            rows.append((OK, f"Container {name}", s[2]))

    banner = f.get("smtp_banner", "")
    rows.append((OK if banner.startswith("220") else FAIL, "SMTP on port 25", banner or "no answer"))
    rows.append((OK if f.get("pg_ok") == "1" else FAIL, "Postgres", "answers queries" if f.get("pg_ok") == "1" else "not answering"))
    panics = int(f.get("pg_panics") or 0)
    if panics:
        rows.append((FAIL, "Postgres crashes", f"{panics} PANIC lines in the period, last at {f.get('pg_last_panic', '?')} UTC"))

    ver = f.get("stalwart_version", "").lstrip("v")
    image = f.get("stalwart_image", "")
    if latest_stalwart and ver:
        behind = tuple(map(int, re.findall(r"\d+", ver)[:3])) < tuple(map(int, re.findall(r"\d+", latest_stalwart)[:3]))
        rows.append((WARN if behind else OK, "Stalwart version",
                     f"{ver}, latest is {latest_stalwart}" + (" — read the changelog and upgrade" if behind else "")))
    else:
        rows.append((WARN, "Stalwart version", f"running {ver or '?'}, latest unknown"))
    if image.endswith(":latest") or ":" not in image:
        rows.append((NOTE, "Stalwart image tag", f"{image} is not pinned; pin a version to upgrade on purpose"))

    errs = int(f.get("stalwart_errors_24h") or 0)
    top = "; ".join(f"{e.split('|', 1)[1]} ×{e.split('|')[0]}" for e in m.get("stalwart_error", []))
    rows.append((WARN if errs > 50 else OK, "Stalwart errors (24 h)", f"{errs}" + (f" — {top}" if top else "")))

    if "queue" in f:
        q = int(f["queue"])
        rows.append((WARN if q > 10 else OK, "Outgoing mail queue", f"{q} message(s) waiting"))
    elif "jmap_error" in f:
        rows.append((WARN, "Outgoing mail queue", f"could not read: {f['jmap_error'][:120]}"))

    end = f.get("cert_end")
    if end:
        try:
            days = (dt.datetime.strptime(end, "%b %d %H:%M:%S %Y %Z") - dt.datetime.now(dt.UTC).replace(tzinfo=None)).days
        except ValueError:
            days = None
        self_signed = f.get("cert_subject") == f.get("cert_issuer")
        status = FAIL if days is not None and days < 7 else WARN if days is not None and days < 21 else OK
        rows.append((status, "SMTP certificate", f"expires in {days} days" + ("; self-signed (rules out MTA-STS/DANE)" if self_signed else f"; issuer {f.get('cert_issuer')}")))
    else:
        rows.append((WARN, "SMTP certificate", "STARTTLS not offered or unreadable"))

    if "backup_age_days" in f:
        age = int(f["backup_age_days"])
        rows.append((WARN if age > 7 else OK, "Newest backup", f"{f['backup_newest']}, {age} day(s) old, on the server's own disk"))
    else:
        rows.append((WARN, "Newest backup", "none found in ~/backups"))

    rows.append((OK if f.get("os_update") in ("UPDATE_STATUS_IDLE", "") else NOTE, "OS",
                 f"{f.get('os', '?')}, {f.get('uptime', '')}" +
                 (f", update state {f['os_update']}" if f.get("os_update") not in ("UPDATE_STATUS_IDLE", "", None) else "")))
    rows.append((OK, "Memory available", f"{f.get('mem_avail_mb', '?')} MB"))


# ------------------------------------------------------------------- dns ----

def check_dns(rep, f):
    rows = rep.section("DNS")
    mx = dig("MX", DOMAIN)
    rows.append((OK if any(l.rstrip(".").endswith(MX_HOST) for l in mx) else FAIL, "MX", ", ".join(mx) or "none"))

    ips = dig("A", MX_HOST)
    ip = ips[0] if ips else None
    if not ip:
        rows.append((FAIL, f"A {MX_HOST}", "none"))
        return None
    ptr = [p.rstrip(".") for p in dig("PTR", ".".join(reversed(ip.split("."))) + ".in-addr.arpa")]
    rows.append((OK if MX_HOST in ptr else FAIL, "Reverse DNS (PTR)", f"{ip} → {', '.join(ptr) or 'none'}"))
    if dig("AAAA", MX_HOST):
        rows.append((NOTE, "IPv6", "mail host has AAAA; it needs its own PTR and SPF coverage"))

    spf = [t for t in txt(DOMAIN) if t.lower().startswith("v=spf1")]
    if len(spf) != 1:
        rows.append((FAIL, "SPF", f"{len(spf)} SPF records (must be exactly 1)"))
    else:
        rows.append((OK if spf[0].endswith("-all") else WARN, "SPF", spf[0]))
    helo = [t for t in txt(MX_HOST) if t.lower().startswith("v=spf1")]
    rows.append((OK if helo else NOTE, f"SPF for {MX_HOST} (HELO)", helo[0] if helo else "none"))

    dmarc = [t for t in txt(f"_dmarc.{DOMAIN}") if t.lower().startswith("v=dmarc1")]
    if len(dmarc) != 1:
        rows.append((FAIL, "DMARC", f"{len(dmarc)} records (must be exactly 1)"))
        rua = False
    else:
        tags = dict(kv.strip().split("=", 1) for kv in dmarc[0].split(";") if "=" in kv)
        p = tags.get("p", "").lower()
        rows.append((OK if p in ("reject", "quarantine") else WARN, "DMARC policy", dmarc[0]))
        rua = "rua" in tags
        rows.append((OK if rua else WARN, "DMARC reports (rua)",
                     tags.get("rua", "no rua= address: nobody sends you reports. Turn on Cloudflare DMARC Management")))

    selectors = [d.split("|") for d in f.get("_multi", {}).get("dkim", [])]
    domains = dict(d.split("|", 1) for d in f.get("_multi", {}).get("domain", []))
    selectors = [s for s in selectors if domains.get(s[2], DOMAIN) == DOMAIN]
    if not selectors:
        rows.append((WARN, "DKIM", "could not read the selectors from Stalwart"))
    for sel, stage, _ in selectors:
        rec = " ".join(txt(f"{sel}._domainkey.{DOMAIN}"))
        has_key = bool(re.search(r"\bp=[A-Za-z0-9+/]{20,}", rec))
        status = OK if has_key else (FAIL if stage == "active" else NOTE)
        kind = re.search(r"k=(\w+)", rec)
        rows.append((status, f"DKIM {sel} ({stage})",
                     f"published, {kind[1] if kind else 'rsa'} key" if has_key else "no public key in DNS"))

    sts = txt(f"_mta-sts.{DOMAIN}")
    tlsrpt = txt(f"_smtp._tls.{DOMAIN}")
    rows.append((OK if tlsrpt else NOTE, "TLS reporting (_smtp._tls)", tlsrpt[0] if tlsrpt else "not set: you won't hear about failed encrypted delivery"))
    rows.append((OK if sts else NOTE, "MTA-STS", sts[0] if sts else "not set (needs a trusted certificate first)"))
    return ip, rua


# ------------------------------------------------------------ blocklists ----

_ns_cache = {}


def list_ns(zone):
    if zone not in _ns_cache:
        _ns_cache[zone] = [n.rstrip(".") for n in dig("NS", zone)][:3]
    return _ns_cache[zone]


def query_list(zone, name):
    """Query a blocklist on its own nameservers. Returns answers or None if unreachable."""
    for ns in list_ns(zone) or [RESOLVER]:
        _, out, _ = run(["dig", "+time=3", "+tries=1", "A", f"{name}.{zone}", f"@{ns}"], timeout=15)
        if "status: NOERROR" in out or "status: NXDOMAIN" in out:
            return dig("A", f"{name}.{zone}", ns)
    return None


def listed(answers):
    # 127.255.255.x (Spamhaus) and 127.0.0.1 (URIBL) mean "query refused", not listed
    return [a for a in answers if a.startswith("127.") and not a.startswith("127.255.") and a != "127.0.0.1"]


def check_blocklists(rep, ip):
    rows = rep.section("Blocklists")
    rev = ".".join(reversed(ip.split(".")))
    for lists, subject, kind in ((IP_LISTS, rev, ip), (DOMAIN_LISTS, DOMAIN, DOMAIN)):
        for zone, test in lists:
            t = query_list(zone, test)
            if not t or not listed(t):
                rows.append((NOTE, f"{zone}", "not checked: the list did not answer its test entry"))
                continue
            a = query_list(zone, subject)
            hits = listed(a or [])
            rows.append((FAIL if hits else OK, zone, f"{kind} LISTED ({', '.join(hits)})" if hits else f"{kind} clean"))


# ----------------------------------------------------------------- dmarc ----

def check_dmarc_reports(rep, env, days, ip, rua):
    rows = rep.section(f"DMARC reports (last {days} days, via Cloudflare)")
    token, zone = env.get("CLOUDFLARE_API_TOKEN"), env.get("CLOUDFLARE_ZONE_ID")
    if not token or not zone:
        rows.append((WARN, "Cloudflare API", "no token or zone id in secrets.env"))
        return
    since = (dt.date.today() - dt.timedelta(days=days)).isoformat()
    q = ('{viewer{zones(filter:{zoneTag:"%s"}){dmarcReportsSourcesAdaptiveGroups(limit:200,'
         'filter:{date_geq:"%s"},orderBy:[sum_totalMatchingMessages_DESC]){'
         'sum{totalMatchingMessages dmarc dkimPass spfPass} dimensions{sourceOrgName sourceIP sourcePTR}}}}}') % (zone, since)
    try:
        d = http_json("https://api.cloudflare.com/client/v4/graphql", json.dumps({"query": q}).encode(),
                      {"Authorization": f"Bearer {token}", "Content-Type": "application/json"})
    except Exception as e:
        rows.append((WARN, "Cloudflare API", f"request failed: {e}"))
        return
    if d.get("errors"):
        rows.append((WARN, "Cloudflare API", d["errors"][0].get("message", "error")[:200]))
        return
    groups = d["data"]["viewer"]["zones"][0]["dmarcReportsSourcesAdaptiveGroups"]
    if not groups:
        rows.append((WARN if not rua else NOTE, "Reports received",
                     "none — the DMARC record has no rua= address" if not rua else "none in this period"))
        return
    own_total = own_fail = other_total = other_fail = 0
    table = ["| Source | IP | Messages | DMARC pass | DKIM pass | SPF pass |", "|---|---|---|---|---|---|"]
    for g in groups:
        s, dim = g["sum"], g["dimensions"]
        total, ok = s["totalMatchingMessages"], s["dmarc"]
        if dim["sourceIP"] == ip:
            own_total += total
            own_fail += total - ok
        else:
            other_total += total
            other_fail += total - ok
        table.append(f"| {dim['sourceOrgName'] or dim['sourcePTR'] or '?'} | {dim['sourceIP']} | {total} | {ok} | {s['dkimPass']} | {s['spfPass']} |")
    rows.append((FAIL if own_fail else OK, "Mail from your server",
                 f"{own_total} message(s), {own_fail} failed DMARC" + (" — check DKIM/SPF" if own_fail else "")))
    if other_total:
        rows.append((WARN if other_total - other_fail else NOTE, "Mail from other sources",
                     f"{other_total} message(s), {other_fail} failed DMARC (rejected by p=reject: likely spoofing)" +
                     ("; some PASSED from another IP — find out who" if other_total - other_fail else "")))
    rep.extra("\n".join(table[:32]))


# ------------------------------------------------------------------ main ----

def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--days", type=int, default=7, help="period for DMARC reports and crash counts (max 31)")
    args = ap.parse_args()
    days = max(1, min(args.days, 31))
    started = dt.datetime.now()
    env = load_secrets()
    rep = Report()

    facts = server_facts(days * 24)
    try:
        latest = http_json("https://api.github.com/repos/stalwartlabs/stalwart/releases/latest")["tag_name"].lstrip("v")
    except Exception:
        latest = None

    dns = check_dns(rep, facts)
    if dns:
        ip, rua = dns
        check_blocklists(rep, ip)
        check_dmarc_reports(rep, env, days, ip, rua)
    check_server(rep, facts, latest)

    md = rep.markdown(started)
    print(md, flush=True)
    os.makedirs(REPORT_DIR, exist_ok=True)
    for name in (f"{started:%Y-%m-%d}.md", "latest.md"):
        with open(os.path.join(REPORT_DIR, name), "w") as fh:
            fh.write(md + "\n")
    print(f"\nSaved to {os.path.join(REPORT_DIR, f'{started:%Y-%m-%d}.md')}", file=sys.stderr)
    sys.exit({FAIL: 2, WARN: 1}.get(rep.worst(), 0))


if __name__ == "__main__":
    main()
