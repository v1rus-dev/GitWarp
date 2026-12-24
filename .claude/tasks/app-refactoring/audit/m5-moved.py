#!/usr/bin/env python3
"""Token balance of crates/app/src between two commits: m5-moved.py BASE [HEAD].

A pure move prints only visibility words, `mod`/`use` lines' names, impl headers and
module comments. Any other token gained or lost is a logic change. String literals are compared whole.
Order is not compared: read `git diff --color-moved=dimmed-zebra` for that.
"""
import re, subprocess, sys
from collections import Counter

TOKEN = re.compile(r'''//[^\n]*|r(#*)".*?"\1|"(?:\\.|[^"\\])*"|'(?:\\[^']+|[^'\\])'|\w+|[^\w\s]''', re.S)

def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout

def tokens(commit):
    count = Counter()
    for path in git("ls-tree", "-r", "--name-only", commit, "crates/app/src").split("\n"):
        if path.endswith(".rs"):
            for match in TOKEN.finditer(git("show", f"{commit}:{path}")):
                text = match.group(0)
                count.update(text.split() if text.startswith("//") else [text])
    count.pop(",", None)  # rustfmt adds and drops trailing commas
    return count

base, head = sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else "HEAD"
old, new = tokens(base), tokens(head)
for token in sorted(set(old) | set(new)):
    if old[token] != new[token]:
        print(f"{new[token] - old[token]:+d}\t{token}")
