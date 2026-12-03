#!/usr/bin/env bash
# One result from the parts of a split test run.
#
#   bash tooling/amalgament/combine-test-runs.sh <whole count> <run folder>...
#
# Each run folder is what the remote runner brings back for one part of a run
# started with RUN_TESTS_FROM_ARCHIVE and RUN_TESTS_PARTITION (see
# run-tests.sh): the step log with that part's RESULT block, and changed.tgz
# with its test-junit.xml. <whole count> is the "whole list" number the
# archive step printed.
#
# Prints, and writes to combined-summary.txt in the first folder's parent:
# each part's Summary line, the totals, whether the parts' "tests run" add up
# to the whole list, and every failing test name. A failure in any part
# counts exactly as it would in one run. A test that passed only after a retry
# is listed as FLAKY with the try it passed on. Each part's junit report and
# SOURCE.txt (what was uploaded for it) are copied beside the summary as
# test-junit-<folder>.xml and SOURCE-<folder>.txt. Refuses to combine parts
# that have no SOURCE.txt or were not run on the same commit. Exits 1 when the
# counts do not add up or a part has no result.
set -u
whole="${1:?the whole list count is required}"
shift
[ "$#" -gt 0 ] || { echo "at least one run folder is required" >&2; exit 2; }
out="$(cd "$(dirname "$1")" && pwd)/combined-summary.txt"
commits=""
for folder in "$@"; do
  commit="$(sed -n 's/^commit=//p' "$folder/SOURCE.txt" 2>/dev/null | head -1)"
  [ -n "$commit" ] || { echo "$folder has no SOURCE.txt naming its commit; not combined" >&2; exit 1; }
  commits="$commits$commit
"
done
if [ "$(printf '%s' "$commits" | sort -u | wc -l | tr -d ' ')" != 1 ]; then
  echo "the parts were not run on one commit; not combined:" >&2
  for folder in "$@"; do echo "  $folder: $(sed -n 's/^commit=//p' "$folder/SOURCE.txt" | head -1)" >&2; done
  exit 1
fi
commit="$(printf '%s' "$commits" | head -1)"
for folder in "$@"; do
  cp "$folder/SOURCE.txt" "$(dirname "$out")/SOURCE-$(basename "$folder").txt"
  if [ -f "$folder/changed.tgz" ]; then
    tar -xzf "$folder/changed.tgz" -C "$folder" ./test-junit.xml 2>/dev/null \
      && cp "$folder/test-junit.xml" "$(dirname "$out")/test-junit-$(basename "$folder").xml"
  fi
done
python3 - "$whole" "$out" "$commit" "$@" <<'PY'
import glob
import os
import re
import sys

whole, out, commit, folders = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4:]
lines = [f"commit: {commit}", ""]
flaky = []
totals = {"run": 0, "passed": 0, "failed": 0, "skipped": 0}
failing = []
complete = True
for folder in folders:
    text = "".join(
        open(path, errors="replace").read() for path in sorted(glob.glob(os.path.join(folder, "sh-*.log")))
    )
    result = text.split("===== RESULT =====")[-1] if "===== RESULT =====" in text else ""
    summary = re.search(r"Summary \[[^\]]*\]\s*(.*)", result)
    if not summary:
        lines.append(f"{os.path.basename(folder)}: NO RESULT")
        complete = False
        continue
    line = summary.group(1)

    def count(word):
        found = re.search(r"(\d+) " + word, line)
        return int(found.group(1)) if found else 0

    totals["run"] += count("tests? run")
    totals["passed"] += count("passed")
    totals["failed"] += count("failed") + count("timed out") + count("exec failed")
    totals["skipped"] += count("skipped")
    lines.append(f"{os.path.basename(folder)}: {summary.group(0).strip()}")
    listed = re.search(r"failed tests \((\d+)\):\n((?:.*\n)*?)test binaries not run", result)
    if listed:
        failing += [name for name in listed.group(2).split("\n") if name.strip()]
    flaky += re.findall(r"^(\S+ FLAKY passed on try \d+/\d+)$", result, re.M)
    left_out = re.search(r"test binaries not run \((\d+)\):", result)
    if left_out and left_out.group(1) != "0":
        lines.append(f"{os.path.basename(folder)}: {left_out.group(1)} test binaries not run")
        complete = False
failing = sorted(set(failing))
adds_up = totals["run"] == whole
lines.append("")
lines.append(f"tests run, all parts: {totals['run']} (whole list: {whole}) {'ADDS UP' if adds_up else 'DOES NOT ADD UP'}")
lines.append(f"passed: {totals['passed']} (of which {len(flaky)} passed only after a retry, listed as FLAKY)")
lines.append(f"failed: {totals['failed']}")
lines.append(f"flaky tests ({len(flaky)}):")
lines += sorted(flaky)
lines.append(f"failed tests ({len(failing)}):")
lines += failing
text = "\n".join(lines) + "\n"
open(out, "w").write(text)
print(text, end="")
print(f"written to {out}")
sys.exit(0 if adds_up and complete else 1)
PY
