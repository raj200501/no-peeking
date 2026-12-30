#!/bin/sh
# Release verification on a fresh clone.
#
#   sh scripts/release-check.sh              # the public repository
#   sh scripts/release-check.sh /path/to/it  # another source, e.g. before a push
#
# Runs the quickstart block of the README as it is written (clone, build,
# demo), then, in that clone: a check for leftovers among the tracked files,
# the format check, the lints, the test suite and the bench smoke run. The
# clone must be unchanged afterwards. Needs git, a stable Rust toolchain with
# rustfmt and clippy, and the network unless the source is local and the
# crates are in the cargo cache.
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
url=https://github.com/raj200501/no-peeking
src=${1:-$url}
work=$(mktemp -d "${TMPDIR:-/tmp}/no-peeking-release.XXXXXX")
trap 'rm -rf "$work"' EXIT

# Run one step; show its output only when it fails.
step() {
    name=$1
    shift
    if "$@" > "$work/step.out" 2>&1; then
        echo "ok    $name"
    else
        status=$?
        cat "$work/step.out"
        echo "FAIL  $name (exit status $status)" >&2
        exit 1
    fi
}

# The first bash block under the Quickstart heading of the README.
awk '/^## Quickstart/ { q = 1 }
     q && /^```bash/ { b = 1; next }
     b && /^```/ { exit }
     b' "$here/README.md" > "$work/quickstart.sh"
if [ "$(sed -n 1p "$work/quickstart.sh")" != "git clone $url" ]; then
    echo "the README quickstart does not start with: git clone $url" >&2
    exit 1
fi
if [ "$src" != "$url" ]; then
    # The same commands with another source for the clone.
    sed 1d "$work/quickstart.sh" > "$work/rest.sh"
    {
        echo 'git clone -q "$RELEASE_CHECK_SOURCE" no-peeking'
        cat "$work/rest.sh"
    } > "$work/quickstart.sh"
fi
echo "quickstart commands:"
sed 's/^/    /' "$work/quickstart.sh"
cd "$work"
RELEASE_CHECK_SOURCE=$src step "README quickstart (clone, release build, demo)" \
    sh -eu "$work/quickstart.sh"

cd "$work/no-peeking"
commit=$(git rev-parse HEAD)

no_leftovers() {
    found=$(git ls-files | grep -E '(\.log|\.tmp|\.orig|\.rej|\.swp|\.bak|~)$|(^|/)\.env' || true)
    if [ -n "$found" ]; then
        echo "temporary or debug files are tracked:"
        echo "$found"
        return 1
    fi
    found=$(git grep -n -I -E 'TODO|FIXME|XXX|todo!\(|unimplemented!\(|dbg!\(' \
        -- . ':(exclude)scripts/release-check.sh' || true)
    if [ -n "$found" ]; then
        echo "unfinished markers:"
        echo "$found"
        return 1
    fi
}

unchanged() {
    found=$(git status --porcelain)
    if [ -n "$found" ]; then
        echo "the checks changed the clone:"
        echo "$found"
        return 1
    fi
}

step "no temporary files, no unfinished markers" no_leftovers
step "cargo fmt --all --check" cargo fmt --all --check
step "cargo clippy --all-targets -- -D warnings" cargo clippy --all-targets -- -D warnings
step "cargo test" cargo test
step "bench envs" target/release/no-peeking bench envs
step "bench transcripts" target/release/no-peeking bench transcripts
step "bench heldout" target/release/no-peeking bench heldout
step "bench scale --sizes 1000 --runs 1" target/release/no-peeking bench scale --sizes 1000 --runs 1
step "the clone is unchanged" unchanged

echo
echo "verified commit $commit from $src"
