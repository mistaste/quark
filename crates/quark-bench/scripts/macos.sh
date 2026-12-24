#!/bin/sh
# Usage: macos.sh /path/to/release/quark-bench /new/results/directory
# Use a new results directory to preserve historical evidence.
set -eu
bin=$1
out=$2
mkdir "$out"
dir=$(mktemp -d "${TMPDIR:-/tmp}/quark-bench-XXXXXX")
cleanup() {
    rm -f "$dir/sample.zip" "$dir/time.txt" "$dir/run.csv"
    rmdir "$dir"
}
trap cleanup EXIT
for mode in open small; do
    printf 'mode,dataset,lanes,run,entries,payload_bytes_per_entry,archive_bytes,ms\n' > "$out/macos-$mode.csv"
    /usr/bin/time -l "$bin" "$mode" >> "$out/macos-$mode.csv" 2>"$out/macos-$mode.time"
done
printf 'mode,dataset,lanes,run,entries,payload_bytes_per_entry,archive_bytes,open_ms,search_ms,nodes,index_retained_bytes,dirs,peak_rss_bytes\n' > "$out/macos-session.csv"
for dataset in grouped_2k shuffled_2k shuffled_100k; do
    "$bin" prepare "$dataset" "$dir/sample.zip"
    i=1
    while [ "$i" -le 24 ]; do
        /usr/bin/time -l "$bin" session "$dataset" "$dir/sample.zip" "$i" > "$dir/run.csv" 2>"$dir/time.txt"
        peak=$(awk '/maximum resident set size/{print $1}' "$dir/time.txt")
        test -n "$peak"
        if [ "$i" -ge 4 ]; then
            printf '%s,%s\n' "$(cat "$dir/run.csv")" "$peak" >> "$out/macos-session.csv"
        fi
        i=$((i + 1))
    done
done
