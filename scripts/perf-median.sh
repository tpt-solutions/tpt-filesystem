#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Turns several runs of the bench suite into a baseline file (TODO Phase 4): for each label,
# the median of its values across the runs. The output is the format perf-check.sh reads:
# label, a tab, then the value, one per line.
#
# Usage: scripts/perf-median.sh RUN1 RUN2 RUN3 [RUN4 ...] > docs/perf-baseline.txt
#   Three runs at least. Each RUN is a file of bench output, as printed by
#   tpt-filesystem-bench or by the perf job in scheduled.yml. Each line that reads
#   "<label> <value> MiB/s" or "<label> <value> ops/s" counts. A label must appear in every run, or it is left out with a warning, so a baseline
#   never rests on fewer runs than the others.
set -euo pipefail

# Three runs at least: fewer do not show how much a run varies on a shared runner.
if [ "$#" -lt 3 ]; then
    echo "usage: perf-median.sh RUN1 RUN2 RUN3 [RUN4 ...] (three runs at least)" >&2
    exit 2
fi

runs=$#
for file in "$@"; do
    awk -v run="$file" '
        {
            unit = 0
            for (i = 2; i <= NF; i++) {
                if ($i == "MiB/s" || $i == "ops/s") { unit = i; break }
            }
            if (unit == 0) next
            label = $1
            for (i = 2; i < unit - 1; i++) label = label " " $i
            printf "%s\t%s\n", label, $(unit - 1)
        }' "$file"
done | awk -F '\t' -v runs="$runs" '
    {
        count[$1]++
        values[$1] = values[$1] " " $2
        if (!($1 in first)) { first[$1] = ++order; labels[order] = $1 }
    }
    END {
        status = 0
        for (k = 1; k <= order; k++) {
            label = labels[k]
            if (count[label] != runs) {
                printf "perf-median: %s appears in %d of %d runs; left out\n", label, count[label], runs > "/dev/stderr"
                status = 1
                continue
            }
            n = split(values[label], v, " ")
            # Insertion sort of the values, which are few.
            for (i = 2; i <= n; i++) {
                x = v[i] + 0
                j = i - 1
                while (j >= 1 && v[j] + 0 > x) { v[j + 1] = v[j]; j-- }
                v[j + 1] = x
            }
            if (n % 2 == 1) median = v[(n + 1) / 2] + 0
            else median = (v[n / 2] + v[n / 2 + 1]) / 2
            printf "%s\t%.2f\n", label, median
        }
        exit status
    }'
