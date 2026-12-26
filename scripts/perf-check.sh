#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Runs the bench suite and compares each throughput with a baseline (TODO Phase 4).
#
# Usage: scripts/perf-check.sh BENCH BASELINE [TOLERANCE]
#   BENCH      the tpt-filesystem-bench binary (build it with --release first)
#   BASELINE   tab-separated file: label, then the expected value, one per line
#   TOLERANCE  a fraction, default 0.5: a result below baseline * TOLERANCE fails
#
# Each bench line reads "<label> <value> MiB/s" or "<label> <value> ops/s". Labels present in
# the output but not in the baseline are printed and not checked. If the baseline file is
# missing, the script only records the numbers and exits 0, so the check can run before a
# baseline has been measured on the runner. Shared runners are noisy: the tolerance is
# deliberately loose, to catch large regressions rather than small drift.
set -euo pipefail

bench=${1:?usage: perf-check.sh BENCH BASELINE [TOLERANCE]}
baseline=${2:?usage: perf-check.sh BENCH BASELINE [TOLERANCE]}
tolerance=${3:-0.5}

output=$("$bench")
printf '%s\n' "$output"

if [ ! -f "$baseline" ]; then
    echo "perf-check: no baseline at $baseline; numbers recorded, nothing compared"
    exit 0
fi

# Lines of "label<TAB>value<TAB>status" for every throughput line, from the bench output.
results=$(printf '%s\n' "$output" | awk '
    {
        unit = 0
        for (i = 2; i <= NF; i++) {
            if ($i == "MiB/s" || $i == "ops/s") { unit = i; break }
        }
        if (unit == 0) next
        label = $1
        for (i = 2; i < unit - 1; i++) label = label " " $i
        printf "%s\t%s\n", label, $(unit - 1)
    }')

failures=0
while IFS=$'\t' read -r label value; do
    expected=$(awk -F'\t' -v l="$label" '$1 == l { print $2 }' "$baseline")
    if [ -z "$expected" ]; then
        echo "perf-check: $label = $value (no baseline entry, not checked)"
        continue
    fi
    if awk -v v="$value" -v e="$expected" -v t="$tolerance" 'BEGIN { exit !(v + 0 >= e * t) }'; then
        echo "perf-check: $label = $value, baseline $expected: ok"
    else
        echo "perf-check: $label = $value, baseline $expected: REGRESSION (below ${tolerance} x baseline)"
        failures=$((failures + 1))
    fi
done <<< "$results"

if [ "$failures" -gt 0 ]; then
    echo "perf-check: $failures regression(s)"
    exit 1
fi
echo "perf-check: no regressions"
