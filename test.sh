#!/usr/bin/env bash
# Rust tests: cargo nextest (libtest JSON) through TDD Guard's Rust reporter, so the guard sees the results
# when it's on. Exits with nextest's status. Usage: ./test.sh [nextest args], e.g. -p goggles
export PATH="$HOME/.cargo/bin:/c/Users/Jakub/.cargo/bin:$PATH" NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1
root="$(cd "$(dirname "$0")" && (pwd -W 2>/dev/null || pwd))"
out="$(mktemp)"
cargo nextest run --no-fail-fast --message-format libtest-json "$@" 2>&1 | tdd-guard-rust --project-root "$root" --passthrough > "$out"
status=${PIPESTATUS[0]}
grep -vE '^\{' "$out" | grep -E 'PASS|FAIL|ABORT|TIMEOUT|LEAK|SIG[A-Z]+|panicked|left:|right:|^error|Summary|warning: unused'
rm -f "$out"
exit "$status"
