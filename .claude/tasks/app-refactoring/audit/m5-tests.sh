#!/bin/sh
# Fails and prints the names when a test of the app crate that existed at the start of M5 is gone.
# Compares the last path segment with its count, so a test may move to another module.
missing=$(cargo test -p app -- --list 2>/dev/null | sed -n 's/: test$//p' | sed 's/.*:://' |
  LC_ALL=C sort | LC_ALL=C comm -23 "$(dirname "$0")/m5-test-names.txt" -)
[ -z "$missing" ] || { echo "missing tests:"; echo "$missing"; exit 1; }
