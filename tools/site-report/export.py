#!/usr/bin/env python3
"""Turn the latest site-report snapshot into the dashboard's dataset files.

Reads snapshot-*.json written by collect.py and writes one JSON file per
dataset, each {"rows": [...], "meta": [...]}, into an export-<date>/ folder
next to it. meta carries this script's and collect.py's own text, so a reader
of the dashboard can see how every number was made. No secrets are read here.

Usage: python3 tools/site-report/export.py [snapshot.json]
"""

import datetime as dt
import glob
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPORT_DIR = os.environ.get("POPOSTA_REPORT_DIR", os.path.expanduser("~/.local/share/poposta/site-report"))

# Core Web Vitals thresholds (good, poor), ms except CLS.
VITALS = [
    ("LCP", "Largest contentful paint", "largestContentfulPaintP75", "lcp", 2500, 4000, "ms"),
    ("INP", "Interaction to next paint", "interactionToNextPaintP75", "inp", 200, 500, "ms"),
    ("CLS", "Cumulative layout shift", "cumulativeLayoutShiftP75", "cls", 0.1, 0.25, ""),
    ("FCP", "First contentful paint", "firstContentfulPaintP75", None, 1800, 3000, "ms"),
    ("TTFB", "Time to first byte", "timeToFirstByteP75", None, 800, 1800, "ms"),
]


def days(end, n):
    return [(end - dt.timedelta(days=i)).isoformat() for i in range(n - 1, -1, -1)]


def ok(section):
    return isinstance(section, dict) and "error" not in section


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else sorted(glob.glob(os.path.join(REPORT_DIR, "snapshot-*.json")))[-1]
    snap = json.load(open(path))
    gen = dt.datetime.fromisoformat(snap["generated_at"])
    today = gen.date()
    out = {}

    v = snap["visitors"]
    if ok(v):
        n = snap["window_days"]
        cur_start = (gen - dt.timedelta(days=n)).date().isoformat()
        prev_start = (gen - dt.timedelta(days=2 * n)).date().isoformat()
        out["visitors_summary"] = [
            {"period": "current", "start": cur_start, "end": today.isoformat(), **v["current"]},
            {"period": "previous", "start": prev_start, "end": cur_start, **v["previous"]},
        ]
        by_day = {d["date"]: d for d in v["daily_28d"]}
        out["visitors_daily"] = [{"date": d, "visits": by_day.get(d, {}).get("visits", 0),
                                  "pageviews": by_day.get(d, {}).get("pageviews", 0)} for d in days(today, 28)]
        out["visitors_breakdown"] = [
            {"dimension": dim, "key": r["key"], "visits": r["visits"], "pageviews": r["pageviews"]}
            for dim, key in (("referrer", "referrers"), ("country", "countries"), ("device", "devices"),
                             ("browser", "browsers"), ("page", "paths"))
            for r in v[key]]
        w = v.get("web_vitals_7d") or {}
        q, s = w.get("quantiles") or {}, w.get("sum") or {}
        rows = []
        for code, name, field, share, good, poor, unit in VITALS:
            raw = q.get(field)
            val = None if raw is None or raw < 0 else (round(raw / 1000) if unit == "ms" else round(raw, 3))
            rating = None if val is None else ("good" if val <= good else "needs improvement" if val <= poor else "poor")
            total = s.get(f"{share}Total") if share else None
            rows.append({"metric": code, "name": name, "p75": val, "unit": unit, "rating": rating,
                         "good_share": (s.get(f"{share}Good", 0) / total) if total else None,
                         "samples": w.get("count", 0)})
        out["web_vitals"] = rows

    sc = snap["search"]
    if ok(sc):
        start, end = sc["range"]
        prev_end = (dt.date.fromisoformat(start) - dt.timedelta(days=1)).isoformat()
        prev_start = (dt.date.fromisoformat(start) - dt.timedelta(days=28)).isoformat()
        out["search_summary"] = [
            {"period": "current", "start": start, "end": end, **{k: sc["current"][k] for k in ("clicks", "impressions", "ctr", "position")}},
            {"period": "previous", "start": prev_start, "end": prev_end, **{k: sc["previous"][k] for k in ("clicks", "impressions", "ctr", "position")}},
        ]
        by_day = {r["keys"][0]: r for r in sc["daily"]}
        out["search_daily"] = [{"date": d, "clicks": by_day.get(d, {}).get("clicks", 0),
                                "impressions": by_day.get(d, {}).get("impressions", 0)} for d in days(dt.date.fromisoformat(end), 28)]
        out["search_queries"] = [{"query": r["keys"][0], "clicks": r["clicks"], "impressions": r["impressions"],
                                  "ctr": r["ctr"], "position": round(r["position"], 1)} for r in sc["queries"]]

    checks = []
    if ok(sc):
        st = sc.get("home_index_status") or {}
        if "error" in st:
            checks.append({"group": "Google", "check": "Home page in Google's index", "status": "warn", "detail": "Couldn't inspect: " + st["error"][:120]})
        else:
            checks.append({"group": "Google", "check": "Home page in Google's index",
                           "status": "ok" if st.get("verdict") == "PASS" else "warn",
                           "detail": f"{st.get('coverageState', 'unknown')}, last crawled {(st.get('lastCrawlTime') or 'never')[:10]}"})
        for sm in sc.get("sitemaps", []):
            c = (sm.get("contents") or [{}])[0]
            checks.append({"group": "Google", "check": "Sitemap " + sm["path"].split("/")[-1],
                           "status": "ok" if sm.get("errors") == "0" else "bad",
                           "detail": f"read {sm.get('lastDownloaded', '')[:10]}, {sm.get('errors')} errors, {sm.get('warnings')} warnings, {c.get('submitted', '?')} URL submitted"})
    h = snap["health"]
    if ok(h):
        checks.append({"group": "Website", "check": "HTTPS", "status": "ok" if h.get("https_status") == 200 else "bad",
                       "detail": f"HTTP {h.get('https_status')}"})
        left = h.get("cert_days_left")
        checks.append({"group": "Website", "check": "Certificate", "status": "ok" if left and left > 20 else "bad",
                       "detail": f"expires {h.get('cert_expires', '')[:10]} ({left} days), auto-renewed by GitHub Pages"})
        for d in h["dns"]:
            checks.append({"group": "DNS", "check": d["record"], "status": "ok" if d["ok"] else "bad",
                           "detail": ", ".join(d["got"]) if d["ok"] else f"got {', '.join(d['got']) or 'nothing'}"})
    out["site_checks"] = checks

    g = snap["github"]
    if ok(g):
        out["github_now"] = [{"stars": g["stars"], "forks": g["forks"], "watchers": g["watchers"],
                              "open_issues": g["open_issues"], "open_prs": g["open_prs"],
                              "views_14d": g["views_14d"]["count"], "view_uniques_14d": g["views_14d"]["uniques"],
                              "clones_14d": g["clones_14d"]["count"], "clone_uniques_14d": g["clones_14d"]["uniques"]}]
        hist = g["traffic_history"]
        dates = sorted({k[:10] for k in hist["views"]} | {k[:10] for k in hist["clones"]} | set(hist["repo"]))
        stars = None
        rows = []
        for d in dates:
            stars = hist["repo"].get(d, {}).get("stars", stars)
            vw, cl = hist["views"].get(d + "T00:00:00Z", {}), hist["clones"].get(d + "T00:00:00Z", {})
            rows.append({"date": d, "views": vw.get("count", 0), "view_uniques": vw.get("uniques", 0),
                         "clones": cl.get("count", 0), "clone_uniques": cl.get("uniques", 0), "stars": stars})
        out["github_daily"] = rows
        out["github_referrers"] = [{"referrer": r["referrer"], "views": r["count"], "uniques": r["uniques"]}
                                   for r in g["referrers_14d"]]

    m = snap["mentions"]
    if ok(m):
        out["mentions"] = [{"source": "Hacker News", "kind": x["type"], "title": x["title"] or "(untitled)",
                            "url": x["url"], "date": (x["created_at"] or "")[:10], "points": x["points"]}
                           for x in m.get("hackernews", [])]

    meta = [
        {"label": "Collected at", "value": snap["generated_at"]},
        {"label": "Snapshot", "value": os.path.basename(path)},
        {"label": "collect.py", "value": open(os.path.join(HERE, "collect.py")).read(), "type": "code", "lang": "python"},
        {"label": "export.py", "value": open(os.path.abspath(__file__)).read(), "type": "code", "lang": "python"},
    ]
    errors = {k: v["error"] for k, v in snap.items() if isinstance(v, dict) and "error" in v}
    if errors:
        meta.insert(1, {"label": "Sections that failed", "value": json.dumps(errors)})
    dest = os.path.join(REPORT_DIR, f"export-{today.isoformat()}")
    os.makedirs(dest, exist_ok=True)
    for name, rows in out.items():
        with open(os.path.join(dest, f"{name}.json"), "w") as f:
            json.dump({"rows": rows, "meta": meta}, f, indent=1)
    print(dest)
    for name, rows in out.items():
        print(f"  {name}: {len(rows)} rows")


if __name__ == "__main__":
    main()
