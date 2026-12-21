#!/usr/bin/env python3
"""Automated, non-editorial catalog metadata importer.

Fetches metadata from package registries (Arch official, crates.io, PyPI) and
emits recce catalog JSONL for automated catalog snapshots. It never writes
editorial prose or relations: descriptions/categories come from upstream
metadata only. Usage-derived relations are computed by the site's lift worker.

Usage:
  scripts/registry_import.py --manager arch ripgrep fd bat > imported.jsonl
  scripts/registry_import.py --manager crates ripgrep serde > imported.jsonl
  scripts/registry_import.py --manager pypi requests flask > imported.jsonl
"""
import argparse
import json
import re
import sys
import urllib.parse
import urllib.request

UA = "recce-registry-import/1 (https://recce.polarisocial.xyz)"


def get_json(url):
    req = urllib.request.Request(url, headers={"User-Agent": UA, "Accept": "application/json"})
    with urllib.request.urlopen(req, timeout=20) as r:
        return json.load(r)


def slug(s):
    s = re.sub(r"[^a-zA-Z0-9]+", "-", s.strip().lower()).strip("-")
    return s[:80] or "unknown"


def arch(pkg):
    base = pkg.lower()
    candidates = [base]
    for prefix in ("python-", "rust-", "lib", "ruby-", "perl-", "nodejs-"):
        if base.startswith(prefix):
            candidates.append(base[len(prefix):])
    d = get_json("https://archlinux.org/packages/search/json/?" + urllib.parse.urlencode({"name": pkg}))
    results = d.get("results") or []
    match = next((r for r in results if r.get("pkgname", "").lower() in (pkg.lower(), base)), None)
    if not match:
        raise LookupError(f"arch package not found: {pkg}")
    name = match.get("pkgname") or pkg
    repo = match.get("repo") or "extra"
    return {
        "id": slug(name),
        "name": name,
        "summary": (match.get("pkgdesc") or "")[:300],
        "description": (match.get("pkgdesc") or "")[:1000],
        "categories": ["package:arch"],
        "tags": ["arch", repo],
        "homepage": match.get("url") or "",
        "package": name,
        "kind": "package",
        "install_hint": f"sudo pacman -S {name}",
        "fit_source": "registry-import:arch",
    }


def crates(pkg):
    d = get_json("https://crates.io/api/v1/crates/" + urllib.parse.quote(pkg))
    c = d.get("crate") or {}
    if not c:
        raise LookupError(f"crates.io crate not found: {pkg}")
    name = c.get("name") or pkg
    desc = c.get("description") or ""
    return {
        "id": slug(name),
        "name": name,
        "summary": desc[:300],
        "description": desc[:1000],
        "categories": ["package:crates"],
        "tags": ["rust", "crates-io"],
        "homepage": c.get("repository") or c.get("homepage") or f"https://crates.io/crates/{name}",
        "package": name,
        "kind": "package",
        "install_hint": f"cargo install {name}",
        "fit_source": "registry-import:crates",
    }


def pypi(pkg):
    d = get_json("https://pypi.org/pypi/" + urllib.parse.quote(pkg) + "/json")
    info = d.get("info") or {}
    if not info:
        raise LookupError(f"pypi package not found: {pkg}")
    name = info.get("name") or pkg
    desc = (info.get("summary") or "")
    return {
        "id": slug(name),
        "name": name,
        "summary": desc[:300],
        "description": desc[:1000],
        "categories": ["package:pypi"],
        "tags": ["python", "pypi"],
        "homepage": info.get("home_page") or info.get("project_urls", {}).get("Homepage") or f"https://pypi.org/project/{name}/",
        "package": name,
        "kind": "package",
        "install_hint": f"pip install {name}",
        "fit_source": "registry-import:pypi",
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--manager", choices=["arch", "crates", "pypi"], default="arch")
    ap.add_argument("packages", nargs="+")
    args = ap.parse_args()
    fn = {"arch": arch, "crates": crates, "pypi": pypi}[args.manager]
    rc = 0
    for pkg in args.packages:
        try:
            item = fn(pkg)
            print(json.dumps(item, ensure_ascii=False))
        except Exception as e:
            print(f"skip {pkg}: {e}", file=sys.stderr)
            rc = 1
    return rc


if __name__ == "__main__":
    sys.exit(main())
