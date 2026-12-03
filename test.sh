#!/bin/sh
# Rust tests through TDD Guard's reporter (it parses nextest's libtest JSON). Usage: ./test.sh [nextest args], e.g. -p goggles
export PATH="$HOME/.cargo/bin:/c/Users/Jakub/.cargo/bin:$PATH" NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1
root="$(cd "$(dirname "$0")" && (pwd -W 2>/dev/null || pwd))"
cargo nextest run --no-fail-fast --message-format libtest-json "$@" 2>&1 | tdd-guard-rust --project-root "$root" --passthrough \
  | grep -vE '^\{' | grep -E 'PASS|FAIL|SIGSEGV|panicked|left:|right:|^error|Summary|warning: unused'
