#!/bin/sh
# Prints the tag the next release takes (v0.2.0), or nothing when the commits
# since the last release hold no feat, fix, perf or breaking change: docs,
# tests and CI alone do not make a release. The version itself is git-cliff's
# (cliff.toml: pre-1.0, features and breaking changes bump the minor).
set -eu

last=$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || true)
range="${last:+$last..}HEAD"

releasable=$(
  {
    git log --format=%s "$range" | grep -E '^(feat|fix|perf)(\([^)]*\))?!?: |^[a-z]+(\([^)]*\))?!: ' || true
    git log --format=%b "$range" | grep -E '^BREAKING[ -]CHANGE: ' || true
  } | head -n 1
)
[ -n "$releasable" ] || exit 0

git cliff --bumped-version 2>/dev/null
