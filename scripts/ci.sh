#!/bin/sh
# Run the checks in scripts/ that this change can reach. CI runs this on
# each pull request into `next`; run it here before pushing. A check is any
# executable scripts/check-*.
#
#   scripts/ci.sh [--all] [--only CHECK | --not CHECK]
#
# --only check-start runs that check alone and --not check-start every
# other one, so two machines can share a run between them (GitHub does:
# .github/workflows/ci.yml). Which checks the change reaches is decided the
# same way in both.
#
# A check says what it depends on in one line near its top:
#
#   # inputs: PATH PATH ...
#
# each a file or a directory (ending in /), from the top of the repository.
# The check runs when a file that differs from `next` is one of them or is
# under one of them, or is the check itself. A check with no such line
# always runs.
#
# What differs is everything between this checkout as it stands, committed
# or not, and the commit where it left `next` (origin/next, or the branch
# named in PIPEOS_CI_BASE).
#
# Every check runs, whatever changed, when: --all is given or
# PIPEOS_CI_ALL=1; this script or anything in .github/ is among the
# changes; or the commit where this left `next` cannot be found. When in
# doubt, it runs. A merge into `next` is run with --all.
set -eu
cd "$(dirname "$0")/.."

# the system image is built once for the whole run: each check that needs it
# asks scripts/build-trial --once for it in this directory, new for this run
PIPEOS_TRIAL=$(mktemp -d)
export PIPEOS_TRIAL
trap 'rm -rf "$PIPEOS_TRIAL"' EXIT

# how long each check took goes after it, and on GitHub into the run's
# summary as well
times=${GITHUB_STEP_SUMMARY:-/dev/null}
printf '| Check | Seconds | |\n|---|---|---|\n' >> "$times"

all=no
only=
not=
usage() { echo "usage: scripts/ci.sh [--all] [--only CHECK | --not CHECK]" >&2; exit 2; }
while [ $# -gt 0 ]; do
    case $1 in
    --all) all=yes ;;
    --only) [ $# -ge 2 ] && [ -z "$only$not" ] || usage; only=$2; shift ;;
    --not) [ $# -ge 2 ] && [ -z "$only$not" ] || usage; not=$2; shift ;;
    *) usage ;;
    esac
    shift
done
if [ -n "$only$not" ] && [ ! -x "scripts/$only$not" ]; then
    echo "ci.sh: there is no scripts/$only$not" >&2
    exit 2
fi
[ "${PIPEOS_CI_ALL:-}" != 1 ] || all=yes
changed=$(mktemp)
trap 'rm -rf "$PIPEOS_TRIAL" "$changed"' EXIT
if [ "$all" = no ]; then
    if left=$(git merge-base HEAD "${PIPEOS_CI_BASE:-origin/next}" 2>/dev/null) &&
        git diff --name-only "$left" > "$changed" 2>/dev/null &&
        git ls-files --others --exclude-standard >> "$changed" 2>/dev/null; then
        if grep -q '^scripts/ci\.sh$\|^\.github/' "$changed"; then all=yes; fi
    else
        all=yes
    fi
fi

# reaches CHECK: whether the change can reach this check
reaches() {
    [ "$all" = no ] || return 0
    inputs=$(sed -n 's/^# inputs: //p' "$1")
    [ -n "$inputs" ] || return 0
    for input in $1 $inputs; do
        if awk -v p="${input%/}" '$0 == p || index($0, p "/") == 1 { found = 1 } END { exit !found }' "$changed"; then
            return 0
        fi
    done
    return 1
}

ran=0
failed=0
skipped=0
began=$(date +%s)
for c in scripts/check-*; do
    [ -x "$c" ] || continue
    # another machine's share of the run: not run here, and not counted
    if [ "$c" = "scripts/$not" ] || { [ -n "$only" ] && [ "$c" != "scripts/$only" ]; }; then
        continue
    fi
    if ! reaches "$c"; then
        skipped=$((skipped + 1))
        echo "-- $c: skipped, none of its inputs changed"
        echo "| \`$c\` | | skipped |" >> "$times"
        continue
    fi
    ran=$((ran + 1))
    echo "== $c"
    from=$(date +%s)
    if "$c"; then how=passed; else how=FAILED; failed=$((failed + 1)); fi
    took=$(($(date +%s) - from))
    echo "-- $c: $took s"
    echo "| \`$c\` | $took | $how |" >> "$times"
done

echo "$ran checks run, $failed failed, $skipped skipped, in $(($(date +%s) - began)) s"
[ "$failed" -eq 0 ]
