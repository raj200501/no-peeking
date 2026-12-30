#!/bin/sh
# Runs the property tests once per seed. A plain `cargo test` draws new
# random cases on every run; here seed N draws the same cases every time,
# so a search over many seeds can be repeated and a failure reproduced.
#
#   sh scripts/property-sweep.sh                         seeds 1 to 300
#   sh scripts/property-sweep.sh 301 1000                seeds 301 to 1000
#   PROPTEST_CASES=5000 sh scripts/property-sweep.sh 1 12    more cases per seed
#
# A failing seed is reported with its output and the sweep goes on. The exit
# status is 0 when every seed passed, 1 when one failed, 2 when the tests
# could not be built or found.

set -u
first=${1:-1}
last=${2:-300}
cd "$(dirname "$0")/.." || exit 2

# The property tests of the library are the functions inside its proptest!
# blocks; tests/properties.rs holds nothing but property tests.
names=$(grep -rl 'proptest::proptest!' src | xargs awk '
    /proptest::proptest! \{/ { inside = 1 }
    inside && /^        fn [a-z_0-9]+\(/ { sub(/\(.*/, "", $2); print $2 }
    /^    }$/ { inside = 0 }')
if [ -z "$names" ]; then
    echo "property-sweep: no property test found under src" >&2
    exit 2
fi

# The two test executables, as cargo names them.
executables=$(cargo test --no-run --lib --test properties --message-format=json 2>/dev/null |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')
library=$(echo "$executables" | grep '/no_peeking-' | head -n 1)
properties=$(echo "$executables" | grep '/properties-' | head -n 1)
if [ ! -x "$library" ] || [ ! -x "$properties" ]; then
    echo "property-sweep: could not build the tests; run cargo test to see why" >&2
    exit 2
fi

log=$(mktemp)
trap 'rm -f "$log"' EXIT
failed=0
seed=$first
while [ "$seed" -le "$last" ]; do
    # shellcheck disable=SC2086
    if ! PROPTEST_RNG_SEED=$seed "$library" $names >"$log" 2>&1 ||
        ! PROPTEST_RNG_SEED=$seed "$properties" >>"$log" 2>&1; then
        failed=$((failed + 1))
        echo "seed $seed failed:"
        cat "$log"
        echo "repeat it with: PROPTEST_RNG_SEED=$seed cargo test"
    fi
    seed=$((seed + 1))
done

count=$(echo "$names" | wc -l)
echo "property-sweep: seeds $first to $last, $count property tests of the library" \
    "and those of tests/properties.rs, $failed seeds failed"
[ "$failed" -eq 0 ]
