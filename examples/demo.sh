#!/bin/sh
# Offline walk through audit, trace and seal on a small example task.
#
#   cargo build --release && sh examples/demo.sh
#
# Needs git and the built binary; nothing is downloaded. Everything is
# written under target/demo (or the directory given as the first argument).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin=${NO_PEEKING:-$here/../target/release/no-peeking}
work=${1:-$here/../target/demo}
if [ ! -x "$bin" ]; then
    echo "no binary at $bin: run cargo build --release first" >&2
    exit 2
fi

rm -rf "$work"
mkdir -p "$work"
work=$(cd "$work" && pwd)
bin=$(cd "$(dirname "$bin")" && pwd)/$(basename "$bin")
cp "$here"/demo/*.patch "$here"/demo/*.jsonl "$work"/

# Fixed identity and dates, independent of the user's git configuration.
GIT_CONFIG_GLOBAL=/dev/null
GIT_CONFIG_NOSYSTEM=1
GIT_AUTHOR_NAME='Dev One'
GIT_AUTHOR_EMAIL=dev.one@example.com
GIT_COMMITTER_NAME=$GIT_AUTHOR_NAME
GIT_COMMITTER_EMAIL=$GIT_AUTHOR_EMAIL
export GIT_CONFIG_GLOBAL GIT_CONFIG_NOSYSTEM GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL
export GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL

commit() {
    git -C "$work/upstream" add -A
    GIT_AUTHOR_DATE="$1 +0000" GIT_COMMITTER_DATE="$1 +0000" \
        git -C "$work/upstream" commit -q -m "$2"
}

# The upstream project: a release with a bug, the fix, one later commit.
git init -q "$work/upstream"
git -C "$work/upstream" symbolic-ref HEAD refs/heads/main
cp -R "$here/demo/project/." "$work/upstream/"
commit 1700046800 "Validate month and day ranges in parse_date"
git -C "$work/upstream" apply "$work/fix.patch" "$work/tests.patch"
commit 1700133200 "Fix leap year rule for century years"
git -C "$work/upstream" apply "$work/later.patch"
commit 1700136800 "Add parse_time"

# The task workspace, prepared the naive way: clone the project and check
# out the parent of the fix. The fix is still in the object store.
git clone -q "$work/upstream" "$work/task"
git -C "$work/task" checkout -q --detach HEAD~2

cd "$work"
run() {
    printf '\n$ no-peeking %s\n' "$*"
    status=0
    "$bin" "$@" || status=$?
    printf '(exit status %s)\n' "$status"
}

echo "== 1. audit: where is the reference fix reachable in the task workspace?"
run audit --workspace task --fix fix.patch --tests tests.patch

echo
echo "== 2. trace: a run that read the fix from the later history"
run trace --transcript retrieved.jsonl --fix fix.patch \
    --final-patch retrieved.patch --workspace task

echo
echo "== 3. trace: a run that worked from the source alone"
run trace --transcript derived.jsonl --fix fix.patch \
    --final-patch derived.patch --workspace task

echo
echo "== 4. seal: a clean copy, verified by a strict audit"
run seal --workspace task --out sealed --bundle history.bundle \
    --fix fix.patch --tests tests.patch

echo
echo "== 5. audit of the sealed copy"
run audit --workspace sealed --fix fix.patch --tests tests.patch --strict
