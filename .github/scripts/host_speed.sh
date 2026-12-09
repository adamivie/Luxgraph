#!/usr/bin/env bash
# Host-speed reference (docs/dev/PERF.md): the adapter profile's kernel / copy bandwidth,
# empty submit round trip and per-pass cost, measured right before or after a GPU
# measurement on the same runner, so a run on a slow (shared) host is visible next to its
# results. Diagnostic only: nothing is normalised, scaled or relaxed with it, and it never
# fails the job.
#   host_speed.sh <lux-engine binary> <report dir> <before|after>
set -u
bin=$1 dir=$2 tag=$3
json="$dir/host-speed-$tag.json"
if "$bin" --log warn bench --adapter-profile --gpu auto --json "$json" >/dev/null 2>"$dir/host-speed-$tag.log"; then
  jq -r --arg tag "$tag" '"**Host-speed reference \($tag) the measurement** (adapter profile, diagnostic, not a gate): kernel \(.kernel_gb_s * 10 | round / 10) GB/s, copy \(.copy_gb_s * 10 | round / 10) GB/s, empty round trip \(.round_trip_ms * 1000 | round / 1000) ms, per pass \(.per_pass_us | round) µs, per submit \(.per_submit_us | round) µs. Quiet runs of the macOS runner measured kernel 39.0 GB/s, round trip 0.715 ms (a320cb1)."' "$json" >> "$dir/host-speed.md"
else
  echo "**Host-speed reference $tag the measurement:** not measured (adapter profile failed, see host-speed-$tag.log)." >> "$dir/host-speed.md"
fi
echo >> "$dir/host-speed.md"
exit 0
