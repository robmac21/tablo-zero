#!/usr/bin/env python3
"""Put your details everywhere the store checks them.

Usage: python3 packaging/set_author.py <github-username> "<Your Name>" [email]
Email defaults to your GitHub no-reply address.
Updates Cargo.toml (the .deb Maintainer), LICENSE and app-builder.json.
"""
import json
import os
import re
import sys

if len(sys.argv) not in (3, 4):
    sys.exit(__doc__)
gh, name = sys.argv[1], sys.argv[2]
email = sys.argv[3] if len(sys.argv) == 4 else f"{gh}@users.noreply.github.com"
root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
repo = f"https://github.com/{gh}/tablo-zero"


def edit(rel, fn):
    p = os.path.join(root, rel)
    text = open(p, encoding="utf-8").read()
    open(p, "w", encoding="utf-8").write(fn(text))


edit("Cargo.toml", lambda t: re.sub(r'^authors = \[.*\]$', f'authors = ["{name} <{email}>"]',
                                    re.sub(r'^repository = ".*"$', f'repository = "{repo}"', t, flags=re.M), flags=re.M))
edit("LICENSE", lambda t: re.sub(r"Copyright \(c\) (\d+) .*", rf"Copyright (c) \1 {name}", t))

p = os.path.join(root, "app-builder.json")
d = json.load(open(p, encoding="utf-8"))
d["store"]["author"] = {"github": gh, "display_name": name}
d["store"]["source_repo"] = repo
with open(p, "w", encoding="utf-8") as f:
    json.dump(d, f, ensure_ascii=False, indent=2)
    f.write("\n")
print(f"Author set to {name} <{email}> (github: {gh}), source repo {repo}")
