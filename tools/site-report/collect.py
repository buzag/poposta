#!/usr/bin/env python3
"""Collect poposta.com analytics into one JSON snapshot.

Sources: Cloudflare Web Analytics (visitors), Google Search Console (search),
GitHub (repo stats and traffic), Hacker News (mentions; Reddit blocks
unauthenticated API use), and live
HTTPS/DNS checks. Standard library only; Google sign-in is signed with the
openssl CLI so nothing has to be installed.

Secrets come from ~/.config/poposta/secrets.env (override with POPOSTA_SECRETS).
Snapshots go to ~/.local/share/poposta/site-report/ (override with
POPOSTA_REPORT_DIR). GitHub only keeps 14 days of traffic, so each run merges
it into github-traffic-history.json there; run at least weekly to keep it whole.

Usage: python3 tools/site-report/collect.py [--days 7]
"""

import argparse
import base64
import datetime as dt
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

UA = "poposta-site-report/1.0"
SITE = "poposta.com"


def load_env(path):
    env = {}
    with open(path) as f:
        for line in f:
            line = line.strip()
            if line and not line.startswith("#") and "=" in line:
                k, v = line.split("=", 1)
                env[k.strip()] = v.strip()
    return env


def http(url, data=None, headers=None, method=None, raw=False):
    h = {"User-Agent": UA}
    h.update(headers or {})
    if isinstance(data, (dict, list)):
        data = json.dumps(data).encode()
        h.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(url, data=data, headers=h, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            body = r.read()
            return body if raw else json.loads(body or b"null")
    except urllib.error.HTTPError as e:
        detail = e.read()[:300].decode(errors="replace")
        raise RuntimeError(f"HTTP {e.code} for {url.split('?')[0]}: {detail}") from None


def guarded(fn):
    """Run one collector; record its error instead of failing the whole run."""
    try:
        return fn()
    except Exception as e:  # noqa: BLE001 - a report with a gap beats no report
        return {"error": f"{type(e).__name__}: {e}"}


# --- Cloudflare Web Analytics ----------------------------------------------

def cloudflare(env, now, days):
    token, account, site_tag = (env["CLOUDFLARE_API_TOKEN"], env["CLOUDFLARE_ACCOUNT_ID"],
                                env["CLOUDFLARE_WEB_ANALYTICS_SITE_TAG"])

    def gql(query, variables):
        d = http("https://api.cloudflare.com/client/v4/graphql",
                 {"query": query, "variables": variables},
                 {"Authorization": f"Bearer {token}"})
        if d.get("errors"):
            raise RuntimeError(d["errors"][0].get("message"))
        return d["data"]["viewer"]["accounts"][0]

    def window(start, end):
        return {"a": account, "f": {"siteTag": site_tag, "bot": 0,
                                    "datetime_geq": iso(start), "datetime_lt": iso(end)}}

    agg = """query($a:String!,$f:AccountRumPageloadEventsAdaptiveGroupsFilter_InputObject!){
      viewer{accounts(filter:{accountTag:$a}){
        rumPageloadEventsAdaptiveGroups(limit:1,filter:$f){count sum{visits}}}}}"""

    def totals(start, end):
        rows = gql(agg, window(start, end))["rumPageloadEventsAdaptiveGroups"]
        return {"pageviews": rows[0]["count"] if rows else 0,
                "visits": rows[0]["sum"]["visits"] if rows else 0}

    def by(dim, start, end, limit=15):
        q = """query($a:String!,$f:AccountRumPageloadEventsAdaptiveGroupsFilter_InputObject!){
          viewer{accounts(filter:{accountTag:$a}){
            rumPageloadEventsAdaptiveGroups(limit:%d,filter:$f,orderBy:[sum_visits_DESC]){
              count sum{visits} dimensions{%s}}}}}""" % (limit, dim)
        rows = gql(q, window(start, end))["rumPageloadEventsAdaptiveGroups"]
        return [{"key": r["dimensions"][dim] or "(none)", "visits": r["sum"]["visits"],
                 "pageviews": r["count"]} for r in rows]

    cur_start, prev_start = now - dt.timedelta(days=days), now - dt.timedelta(days=2 * days)
    vitals_start = now - dt.timedelta(days=7)
    daily_q = """query($a:String!,$f:AccountRumPageloadEventsAdaptiveGroupsFilter_InputObject!){
      viewer{accounts(filter:{accountTag:$a}){
        rumPageloadEventsAdaptiveGroups(limit:100,filter:$f,orderBy:[date_ASC]){
          count sum{visits} dimensions{date}}}}}"""
    # Wider ranges come back silently empty, so ask for 7 days at a time.
    daily = []
    for week in range(4, 0, -1):
        start, end = now - dt.timedelta(days=7 * week), now - dt.timedelta(days=7 * (week - 1))
        daily += [{"date": r["dimensions"]["date"], "visits": r["sum"]["visits"], "pageviews": r["count"]}
                  for r in gql(daily_q, window(start, end))["rumPageloadEventsAdaptiveGroups"]]
    merged = {}
    for d in daily:  # a day split across two windows is summed back together
        m = merged.setdefault(d["date"], {"date": d["date"], "visits": 0, "pageviews": 0})
        m["visits"] += d["visits"]
        m["pageviews"] += d["pageviews"]
    daily = sorted(merged.values(), key=lambda d: d["date"])

    vitals_q = """query($a:String!,$f:AccountRumWebVitalsEventsAdaptiveGroupsFilter_InputObject!){
      viewer{accounts(filter:{accountTag:$a}){
        rumWebVitalsEventsAdaptiveGroups(limit:1,filter:$f){
          count
          quantiles{largestContentfulPaintP75 interactionToNextPaintP75
                    cumulativeLayoutShiftP75 timeToFirstByteP75 firstContentfulPaintP75}
          sum{lcpGood lcpTotal inpGood inpTotal clsGood clsTotal}}}}}"""
    vitals = guarded(lambda: (gql(vitals_q, window(vitals_start, now))
                              ["rumWebVitalsEventsAdaptiveGroups"] or [None])[0])

    return {
        "current": totals(cur_start, now),
        "previous": totals(prev_start, cur_start),
        "daily_28d": daily,
        "referrers": by("refererHost", cur_start, now),
        "countries": by("countryName", cur_start, now),
        "devices": by("deviceType", cur_start, now, 5),
        "browsers": by("userAgentBrowser", cur_start, now, 8),
        "paths": by("requestPath", cur_start, now),
        "web_vitals_7d": vitals,
    }


# --- Google Search Console --------------------------------------------------

def google_token(key_path, scope):
    k = json.load(open(key_path))
    b64 = lambda x: base64.urlsafe_b64encode(x).rstrip(b"=")
    now = int(time.time())
    msg = (b64(json.dumps({"alg": "RS256", "typ": "JWT"}).encode()) + b"." +
           b64(json.dumps({"iss": k["client_email"], "scope": scope, "aud": k["token_uri"],
                           "iat": now, "exp": now + 3600}).encode()))
    fd, key_file = tempfile.mkstemp()
    try:
        os.write(fd, k["private_key"].encode())
        os.close(fd)
        sig = subprocess.run(["openssl", "dgst", "-sha256", "-sign", key_file],
                             input=msg, capture_output=True, check=True).stdout
    finally:
        os.unlink(key_file)
    body = urllib.parse.urlencode({"grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
                                   "assertion": (msg + b"." + b64(sig)).decode()}).encode()
    return http(k["token_uri"], body, {"Content-Type": "application/x-www-form-urlencoded"})["access_token"]


def search_console(env, today):
    tok = google_token(env["GSC_CREDENTIALS"], "https://www.googleapis.com/auth/webmasters.readonly")
    auth = {"Authorization": f"Bearer {tok}"}
    site = env["GSC_SITE"]
    base = f"https://www.googleapis.com/webmasters/v3/sites/{urllib.parse.quote(site, safe='')}"

    def query(dims, start, end, limit=25):
        d = http(f"{base}/searchAnalytics/query",
                 {"startDate": start.isoformat(), "endDate": end.isoformat(),
                  "dimensions": dims, "rowLimit": limit, "dataState": "all"}, auth)
        return [{"keys": r.get("keys", []), "clicks": r["clicks"], "impressions": r["impressions"],
                 "ctr": r["ctr"], "position": r["position"]} for r in d.get("rows", [])]

    def totals(start, end):
        rows = query([], start, end, 1)
        return rows[0] if rows else {"clicks": 0, "impressions": 0, "ctr": 0, "position": None}

    end, start = today, today - dt.timedelta(days=27)
    prev_end, prev_start = start - dt.timedelta(days=1), start - dt.timedelta(days=28)
    inspect = guarded(lambda: http(
        "https://searchconsole.googleapis.com/v1/urlInspection/index:inspect",
        {"inspectionUrl": f"https://{SITE}/", "siteUrl": site}, auth)
        .get("inspectionResult", {}).get("indexStatusResult"))
    return {
        "range": [start.isoformat(), end.isoformat()],
        "current": totals(start, end),
        "previous": totals(prev_start, prev_end),
        "daily": query(["date"], start, end, 100),
        "queries": query(["query"], start, end, 50),
        "pages": query(["page"], start, end, 20),
        "countries": query(["country"], start, end, 15),
        "devices": query(["device"], start, end, 5),
        "sitemaps": http(f"{base}/sitemaps", headers=auth).get("sitemap", []),
        "home_index_status": inspect,
    }


# --- GitHub -------------------------------------------------------------------

def github(env, history_path):
    repo = env.get("GITHUB_REPO", "buzag/poposta")
    h = {"Authorization": f"Bearer {env['GITHUB_TOKEN']}", "Accept": "application/vnd.github+json"}
    api = f"https://api.github.com/repos/{repo}"
    r = http(api, headers=h)

    prs = http(f"{api}/pulls?state=open&per_page=100", headers=h)
    releases = http(f"{api}/releases?per_page=20", headers=h)
    views = http(f"{api}/traffic/views?per=day", headers=h)
    clones = http(f"{api}/traffic/clones?per=day", headers=h)

    hist = json.load(open(history_path)) if os.path.exists(history_path) else {}
    for key in ("views", "clones", "repo"):
        hist.setdefault(key, {})
    # Fine-grained tokens can't list stargazers, so star growth comes from these daily counts.
    hist["repo"][dt.date.today().isoformat()] = {"stars": r["stargazers_count"], "forks": r["forks_count"],
                                                 "watchers": r["subscribers_count"]}
    for kind, data in (("views", views), ("clones", clones)):
        for day in data.get(kind, []):
            # GitHub revises the latest days upward; keep the highest figure seen.
            old = hist[kind].get(day["timestamp"], {"count": 0, "uniques": 0})
            hist[kind][day["timestamp"]] = {"count": max(old["count"], day["count"]),
                                            "uniques": max(old["uniques"], day["uniques"])}
    with open(history_path, "w") as f:
        json.dump(hist, f, indent=1, sort_keys=True)

    return {
        "repo": repo,
        "stars": r["stargazers_count"], "forks": r["forks_count"],
        "watchers": r["subscribers_count"],
        "open_prs": len(prs), "open_issues": r["open_issues_count"] - len(prs),
        "created_at": r["created_at"], "pushed_at": r["pushed_at"],
        "views_14d": {"count": views.get("count"), "uniques": views.get("uniques")},
        "clones_14d": {"count": clones.get("count"), "uniques": clones.get("uniques")},
        "referrers_14d": http(f"{api}/traffic/popular/referrers", headers=h),
        "paths_14d": [{"path": p["path"], "count": p["count"], "uniques": p["uniques"]}
                      for p in http(f"{api}/traffic/popular/paths", headers=h)],
        "releases": [{"tag": x["tag_name"], "published_at": x["published_at"],
                      "downloads": sum(a["download_count"] for a in x.get("assets", []))}
                     for x in releases],
        "traffic_history": hist,
    }


# --- Mentions ------------------------------------------------------------------

def mentions():
    out = {}
    hn = http("https://hn.algolia.com/api/v1/search_by_date?query=poposta&tags=(story,comment)&hitsPerPage=50")
    # Algolia matches loosely; keep hits that really contain the name.
    hits = [x for x in hn.get("hits", [])
            if "poposta" in " ".join(str(x.get(f) or "") for f in
                                     ("title", "url", "story_text", "comment_text")).lower()]
    out["hackernews"] = [{"title": x.get("title") or x.get("story_title"),
                          "type": "story" if "story" in x.get("_tags", []) else "comment",
                          "url": f"https://news.ycombinator.com/item?id={x['objectID']}",
                          "points": x.get("points"), "comments": x.get("num_comments"),
                          "created_at": x.get("created_at")}
                         for x in hits]
    return out



# --- Site health ---------------------------------------------------------------

EXPECTED_DNS = {
    ("A", SITE): {"185.199.108.153", "185.199.109.153", "185.199.110.153", "185.199.111.153"},
    ("AAAA", SITE): {"2606:50c0:8000::153", "2606:50c0:8001::153", "2606:50c0:8002::153", "2606:50c0:8003::153"},
    ("CNAME", f"www.{SITE}"): {"buzag.github.io."},
    # poposta.com receives mail on the production server, mail.poposta.com.
    ("MX", SITE): {"10 mail.poposta.com."},
    ("TXT", f"_dmarc.{SITE}"): {'"v=DMARC1; p=reject; sp=reject; adkim=s; aspf=s; rua=mailto:info@poposta.com"'},
}


def health():
    out = {}
    req = urllib.request.Request(f"https://{SITE}/", headers={"User-Agent": UA}, method="HEAD")
    with urllib.request.urlopen(req, timeout=20) as r:
        out["https_status"] = r.status
    pem = subprocess.run(["openssl", "s_client", "-connect", f"{SITE}:443", "-servername", SITE],
                         input=b"", capture_output=True, timeout=20).stdout
    end = subprocess.run(["openssl", "x509", "-noout", "-enddate", "-issuer"], input=pem,
                         capture_output=True).stdout.decode()
    for line in end.splitlines():
        if line.startswith("notAfter="):
            expiry = dt.datetime.strptime(line[9:], "%b %d %H:%M:%S %Y %Z").replace(tzinfo=dt.timezone.utc)
            out["cert_expires"] = expiry.isoformat()
            out["cert_days_left"] = (expiry - dt.datetime.now(dt.timezone.utc)).days
        elif line.startswith("issuer="):
            out["cert_issuer"] = line[7:].strip()
    out["dns"] = []
    for (rtype, name), want in EXPECTED_DNS.items():
        got = set(subprocess.run(["dig", "+short", rtype, name, "@1.1.1.1"], capture_output=True,
                                 text=True, timeout=15).stdout.split("\n")) - {""}
        if rtype == "TXT" or rtype == "MX":
            got = {g.strip() for g in got}
        out["dns"].append({"record": f"{rtype} {name}", "ok": got == want,
                           "got": sorted(got), "want": sorted(want)})
    return out


def iso(t):
    return t.strftime("%Y-%m-%dT%H:%M:%SZ")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--days", type=int, default=7, help="length of the comparison window (default 7)")
    args = ap.parse_args()

    env = load_env(os.environ.get("POPOSTA_SECRETS", os.path.expanduser("~/.config/poposta/secrets.env")))
    out_dir = os.environ.get("POPOSTA_REPORT_DIR", os.path.expanduser("~/.local/share/poposta/site-report"))
    os.makedirs(out_dir, exist_ok=True)

    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    snap = {
        "generated_at": now.isoformat(),
        "window_days": args.days,
        "visitors": guarded(lambda: cloudflare(env, now, args.days)),
        "search": guarded(lambda: search_console(env, now.date())),
        "github": guarded(lambda: github(env, os.path.join(out_dir, "github-traffic-history.json"))),
        "mentions": guarded(mentions),
        "health": guarded(health),
    }
    path = os.path.join(out_dir, f"snapshot-{now.date().isoformat()}.json")
    with open(path, "w") as f:
        json.dump(snap, f, indent=1)
    errors = [k for k, v in snap.items() if isinstance(v, dict) and "error" in v]
    print(path)
    if errors:
        print("sections with errors: " + ", ".join(errors), file=sys.stderr)


if __name__ == "__main__":
    main()
