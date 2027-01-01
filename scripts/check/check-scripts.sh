#!/bin/sh
# Every pinned fight verifies.
#
# This is what `.github/workflows/ci.yml` runs, given to a checkout, so a
# branch is held to the same pins before it is pushed. The pins are the fight
# documents under `tests/`, each fought again by the simulator and
# compared with what the game recorded. `xargs -0 -P "$jobs" -n 1` hands each
# fixture path to its own `mechcore verify` process across up to 48 workers by
# default (`min(nproc, 48)`), or `JOBS` / `MECHCORE_JOBS` workers when set.
# The checker fails after every fixture finishes if any failed. Each process
# writes to its own files, so long reports cannot interleave. After every
# process finishes, reports are emitted in fixture-path order and kept with
# stderr and exit codes.
#
#     scripts/check/check-scripts.sh                 against target/release-fast/mechcore
#     scripts/check/check-scripts.sh 'tests/units/centurion/*.yaml'
#     scripts/check/check-scripts.sh --manifest path/to/manifest.txt
#     scripts/check/check-scripts.sh --expect-refused path/to/manifest.txt
#     scripts/check/check-scripts.sh --expect-refused path/to/manifest.txt 'tests/mechanics/buffs/*.yaml'
#     MECHCORE=target/debug/mechcore scripts/check/check-scripts.sh
#     MECHCORE_JOBS=8 scripts/check/check-scripts.sh
#     JOBS=1 scripts/check/check-scripts.sh          one fight at a time
#     FIXTURE_REPORT_DIR=reports/fixtures scripts/check/check-scripts.sh
set -eu
cd "$(dirname "$0")/../.."

usage() {
    cat >&2 <<'EOF'
usage: scripts/check/check-scripts.sh [options] [<pathspec>...]

Modes:
  (default)                         Verify all tracked tests/*.yaml (or matching pathspecs).
  --manifest <file>                 Tier 1 gate: verify every fixture listed in <file> (must pass 100%).
  --expect-refused <file> [paths..] Tier 2 gate: verify every tracked tests/*.yaml kind:fight NOT in
                                    <file> refuses cleanly (fails on unexpected pass, diff, or panic).
  -h, --help                        Show this usage text.

Environment:
  MECHCORE              Path to mechcore binary (default: target/release-fast/mechcore)
  MECHCORE_PACK         Pack path or selector (default: ./packs/mechabellum)
  JOBS / MECHCORE_JOBS  Worker count (default: min(nproc, 48))
  FIXTURE_REPORT_DIR    Output directory for run reports (default: work/check/fixtures)
EOF
}

bin=${MECHCORE:-target/release-fast/mechcore}
pack=${MECHCORE_PACK:-./packs/mechabellum}

mode=verify
manifest=''
while [ "$#" -gt 0 ]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        --manifest)
            if [ "$#" -lt 2 ] || [ -z "$2" ]; then
                echo '--manifest requires a file path' >&2
                exit 2
            fi
            if [ "$mode" != verify ]; then
                echo '--manifest cannot be combined with --expect-refused' >&2
                exit 2
            fi
            mode=manifest
            manifest=$2
            shift 2
            ;;
        --manifest=*)
            if [ "$mode" != verify ]; then
                echo '--manifest cannot be combined with --expect-refused' >&2
                exit 2
            fi
            mode=manifest
            manifest=${1#--manifest=}
            if [ -z "$manifest" ]; then
                echo '--manifest requires a file path' >&2
                exit 2
            fi
            shift
            ;;
        --expect-refused)
            if [ "$#" -lt 2 ] || [ -z "$2" ]; then
                echo '--expect-refused requires a manifest file path' >&2
                exit 2
            fi
            if [ "$mode" != verify ]; then
                echo '--expect-refused cannot be combined with --manifest' >&2
                exit 2
            fi
            mode=expect-refused
            manifest=$2
            shift 2
            ;;
        --expect-refused=*)
            if [ "$mode" != verify ]; then
                echo '--expect-refused cannot be combined with --manifest' >&2
                exit 2
            fi
            mode=expect-refused
            manifest=${1#--expect-refused=}
            if [ -z "$manifest" ]; then
                echo '--expect-refused requires a manifest file path' >&2
                exit 2
            fi
            shift
            ;;
        --)
            shift
            break
            ;;
        -*)
            printf 'Unknown option: %s\n' "$1" >&2
            usage
            exit 2
            ;;
        *)
            break
            ;;
    esac
done

if [ "$mode" = manifest ] && [ "$#" -gt 0 ]; then
    echo '--manifest does not accept additional pathspec arguments' >&2
    exit 2
fi

case "$bin" in
    */*)
        if [ ! -x "$bin" ]; then
            printf 'mechcore binary not found or not executable: %s\n' "$bin" >&2
            if [ -z "${MECHCORE:-}" ]; then
                printf 'Build it first with: cargo build --profile release-fast -p mechcore\n' >&2
            fi
            exit 2
        fi
        ;;
    *)
        if ! command -v "$bin" >/dev/null 2>&1; then
            printf 'mechcore binary not found in PATH: %s\n' "$bin" >&2
            exit 2
        fi
        ;;
esac

if [ -n "${JOBS:-}" ]; then
    jobs=$JOBS
elif [ -n "${MECHCORE_JOBS:-}" ]; then
    jobs=$MECHCORE_JOBS
else
    jobs=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)
    case "$jobs" in
        ''|*[!0-9]*) jobs=1 ;;
    esac
    if [ "$jobs" -gt 48 ]; then
        jobs=48
    fi
fi
case "$jobs" in
    ''|*[!0-9]*) echo 'JOBS/MECHCORE_JOBS must be a positive integer' >&2; exit 2 ;;
esac
if [ "$jobs" -le 0 ]; then
    echo 'JOBS/MECHCORE_JOBS must be a positive integer' >&2
    exit 2
fi

report_root=${FIXTURE_REPORT_DIR:-work/check/fixtures}
mkdir -p "$report_root"
report_root=$(cd "$report_root" && pwd)
fixture_reports=$(mktemp -d "$report_root/run.XXXXXX")
fixture_bin=$bin
fixture_pack=$pack
export fixture_bin fixture_pack fixture_reports

load_manifest() {
    _manifest_path=$1
    _out_sorted=$2
    if [ ! -f "$_manifest_path" ]; then
        printf 'Manifest file not found: %s\n' "$_manifest_path" >&2
        exit 2
    fi
    awk '
        {
            sub(/\r$/, "")
            sub(/^[[:space:]]+/, "")
            sub(/[[:space:]]+$/, "")
            if ($0 == "" || substr($0, 1, 1) == "#") next
            print
        }
    ' "$_manifest_path" > "$fixture_reports/manifest.raw"
    if [ ! -s "$fixture_reports/manifest.raw" ]; then
        printf 'Manifest contains no fixture paths: %s\n' "$_manifest_path" >&2
        exit 2
    fi
    LC_ALL=C sort "$fixture_reports/manifest.raw" > "$fixture_reports/manifest.all"
    LC_ALL=C sort -u "$fixture_reports/manifest.raw" > "$_out_sorted"
    if ! cmp -s "$fixture_reports/manifest.all" "$_out_sorted"; then
        echo 'Manifest contains duplicate fixture paths:' >&2
        LC_ALL=C uniq -d "$fixture_reports/manifest.all" >&2
        exit 2
    fi
    git ls-files -- 'tests/*.yaml' | LC_ALL=C sort > "$fixture_reports/tracked.sorted"
    LC_ALL=C comm -23 "$_out_sorted" "$fixture_reports/tracked.sorted" > "$fixture_reports/manifest.unknown"
    if [ -s "$fixture_reports/manifest.unknown" ]; then
        echo 'Manifest lists untracked or missing fixture paths:' >&2
        cat "$fixture_reports/manifest.unknown" >&2
        exit 2
    fi
}

is_structured_refusal() {
    # A clean Tier 2 refusal from `mechcore verify` is a single-line JSON
    # `mechcore.verify-result` object for a `fight` with `valid:false`,
    # empty `differences`, and a simulator refusal error (`the simulator does
    # not fight it:`).
    [ -s "$1" ] || return 1
    _line=''
    _extra=''
    {
        IFS= read -r _line || [ -n "$_line" ] || return 1
        if IFS= read -r _extra || [ -n "$_extra" ]; then
            return 1
        fi
    } < "$1"
    case "$_line" in
        '{'*'}') ;;
        *) return 1 ;;
    esac
    case "$_line" in
        *'"schema":"mechcore.verify-result"'*) ;;
        *) return 1 ;;
    esac
    case "$_line" in
        *'"valid":false'*) ;;
        *) return 1 ;;
    esac
    case "$_line" in
        *'"kind":"fight"'*) ;;
        *) return 1 ;;
    esac
    case "$_line" in
        *'"differences":[]'*) ;;
        *) return 1 ;;
    esac
    case "$_line" in
        *'"error":"the simulator does not fight it:'*) return 0 ;;
        *) return 1 ;;
    esac
}

is_json_report() {
    [ -s "$1" ] || return 1
    _line=''
    _extra=''
    {
        IFS= read -r _line || [ -n "$_line" ] || return 1
        if IFS= read -r _extra || [ -n "$_extra" ]; then
            return 1
        fi
    } < "$1"
    case "$_line" in
        '{'*'"schema":"mechcore.verify-result"'*'}') return 0 ;;
        *) return 1 ;;
    esac
}

case "$mode" in
    verify)
        if [ "$#" -gt 0 ]; then
            git ls-files -z -- "$@" > "$fixture_reports/fixtures.paths"
        else
            git ls-files -z -- 'tests/*.yaml' > "$fixture_reports/fixtures.paths"
        fi
        tr '\000' '\n' < "$fixture_reports/fixtures.paths" > "$fixture_reports/fixtures.txt"
        if [ ! -s "$fixture_reports/fixtures.txt" ]; then
            echo 'No tracked fight fixtures were found' >&2
            exit 2
        fi
        ;;
    manifest)
        load_manifest "$manifest" "$fixture_reports/manifest.sorted"
        cp "$fixture_reports/manifest.sorted" "$fixture_reports/fixtures.txt"
        tr '\n' '\000' < "$fixture_reports/fixtures.txt" > "$fixture_reports/fixtures.paths"
        ;;
    expect-refused)
        load_manifest "$manifest" "$fixture_reports/manifest.sorted"
        if [ "$#" -gt 0 ]; then
            git ls-files -z -- "$@" > "$fixture_reports/candidates.paths"
        else
            git ls-files -z -- 'tests/*.yaml' > "$fixture_reports/candidates.paths"
        fi
        if [ ! -s "$fixture_reports/candidates.paths" ]; then
            echo 'No tracked fixtures matched the pathspec' >&2
            exit 2
        fi
        grep_status=0
        xargs -0 grep -l '^kind:[[:space:]]*fight[[:space:]]*$' \
            < "$fixture_reports/candidates.paths" \
            > "$fixture_reports/candidates.fights" || grep_status=$?
        if [ "$grep_status" -ne 0 ] && [ "$grep_status" -ne 1 ] && [ "$grep_status" -ne 123 ]; then
            echo 'Failed to filter tracked kind: fight fixtures' >&2
            exit 2
        fi
        LC_ALL=C sort -u "$fixture_reports/candidates.fights" > "$fixture_reports/candidates.sorted"
        LC_ALL=C comm -23 "$fixture_reports/candidates.sorted" "$fixture_reports/manifest.sorted" \
            > "$fixture_reports/fixtures.txt"
        if [ ! -s "$fixture_reports/fixtures.txt" ]; then
            printf 'Deferred fights: 0 remaining (all candidate fights are in %s)\nReports: %s\n' \
                "$manifest" "$fixture_reports" > "$fixture_reports/summary.txt"
            cat "$fixture_reports/summary.txt" >&2
            exit 0
        fi
        tr '\n' '\000' < "$fixture_reports/fixtures.txt" > "$fixture_reports/fixtures.paths"
        ;;
esac

# A verify exit of 255 must not make xargs abandon the remaining fixtures.
# The worker records its status and succeeds; the parent fails after reading
# every status. Worker failures themselves leave an incomplete report.
workers_status=0
xargs -0 -P "$jobs" -n 1 sh -c '
    set -eu
    fixture=$1
    report="$fixture_reports/$fixture"
    mkdir -p "$(dirname "$report")"
    status=0
    "$fixture_bin" --pack "$fixture_pack" verify "$fixture" > "$report.json" 2> "$report.stderr" || status=$?
    printf "%s\n" "$status" > "$report.status"
' fixture-worker < "$fixture_reports/fixtures.paths" || workers_status=$?

if [ "$mode" != expect-refused ]; then
    passed=0
    failed=0
    incomplete=0
    : > "$fixture_reports/results.jsonl"
    : > "$fixture_reports/failures.jsonl"
    : > "$fixture_reports/stderr.log"
    : > "$fixture_reports/status.tsv"
    while IFS= read -r fixture; do
        report="$fixture_reports/$fixture"
        status=missing
        if [ -f "$report.status" ]; then
            status=$(cat "$report.status")
        fi
        printf '%s\t%s\n' "$fixture" "$status" >> "$fixture_reports/status.tsv"
        if [ -f "$report.json" ]; then
            cat "$report.json" >> "$fixture_reports/results.jsonl"
        fi
        case "$status" in
            0) passed=$((passed + 1)) ;;
            missing) incomplete=$((incomplete + 1)) ;;
            *)
                failed=$((failed + 1))
                if [ -f "$report.json" ]; then
                    cat "$report.json" >> "$fixture_reports/failures.jsonl"
                fi
                ;;
        esac
        if [ "$status" != 0 ] || [ -s "$report.stderr" ]; then
            printf '\n%s (exit %s)\n' "$fixture" "$status" >> "$fixture_reports/stderr.log"
            if [ -f "$report.stderr" ]; then
                cat "$report.stderr" >> "$fixture_reports/stderr.log"
            fi
        fi
    done < "$fixture_reports/fixtures.txt"

    # Emit complete JSON reports, including every expected/actual difference.
    # The artifact is authoritative if a CI log viewer limits what it displays.
    cat "$fixture_reports/results.jsonl"
    cat "$fixture_reports/stderr.log" >&2
    printf 'Fixtures: %s passed, %s failed, %s incomplete\nReports: %s\n' \
        "$passed" "$failed" "$incomplete" "$fixture_reports" > "$fixture_reports/summary.txt"
    cat "$fixture_reports/summary.txt" >&2
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
        printf 'Fixtures: %s passed, %s failed, %s incomplete. Complete reports are in the `fixture-verify` artifact.\n' \
            "$passed" "$failed" "$incomplete" >> "$GITHUB_STEP_SUMMARY"
    fi
    if [ "$workers_status" -ne 0 ] || [ "$incomplete" -ne 0 ]; then
        exit 2
    fi
    if [ "$failed" -ne 0 ]; then
        exit 1
    fi
else
    refused=0
    unexpected_pass=0
    mismatched=0
    crashed=0
    incomplete=0
    : > "$fixture_reports/results.jsonl"
    : > "$fixture_reports/failures.jsonl"
    : > "$fixture_reports/unexpected_passes.txt"
    : > "$fixture_reports/mismatches.txt"
    : > "$fixture_reports/crashes.txt"
    : > "$fixture_reports/stderr.log"
    : > "$fixture_reports/status.tsv"
    while IFS= read -r fixture; do
        report="$fixture_reports/$fixture"
        status=missing
        if [ -f "$report.status" ]; then
            status=$(cat "$report.status")
        fi
        if [ -f "$report.json" ]; then
            cat "$report.json" >> "$fixture_reports/results.jsonl"
        fi
        verdict=crashed
        if [ "$status" = missing ]; then
            incomplete=$((incomplete + 1))
            verdict=incomplete
            printf '\n%s (incomplete)\n' "$fixture" >> "$fixture_reports/stderr.log"
        elif [ "$status" = 0 ]; then
            unexpected_pass=$((unexpected_pass + 1))
            verdict=unexpected_pass
            printf '%s\n' "$fixture" >> "$fixture_reports/unexpected_passes.txt"
            if [ -f "$report.json" ]; then
                cat "$report.json" >> "$fixture_reports/failures.jsonl"
            fi
            printf '\n%s (exit 0: unexpectedly passed; promote into %s)\n' \
                "$fixture" "$manifest" >> "$fixture_reports/stderr.log"
        elif [ "$status" = 1 ] && [ ! -s "$report.stderr" ] && is_structured_refusal "$report.json"; then
            refused=$((refused + 1))
            verdict=refused
        elif [ "$status" = 1 ] && [ ! -s "$report.stderr" ] && is_json_report "$report.json"; then
            mismatched=$((mismatched + 1))
            verdict=mismatch
            printf '%s\n' "$fixture" >> "$fixture_reports/mismatches.txt"
            cat "$report.json" >> "$fixture_reports/failures.jsonl"
            printf '\n%s (exit 1: not a structured simulator refusal; possible hash/outcome mismatch or parse error)\n' \
                "$fixture" >> "$fixture_reports/stderr.log"
        else
            crashed=$((crashed + 1))
            verdict=crashed
            printf '%s\n' "$fixture" >> "$fixture_reports/crashes.txt"
            if [ -f "$report.json" ]; then
                cat "$report.json" >> "$fixture_reports/failures.jsonl"
            fi
            printf '\n%s (exit %s: crash, panic, or invalid verify output)\n' \
                "$fixture" "$status" >> "$fixture_reports/stderr.log"
            if [ -f "$report.stderr" ]; then
                cat "$report.stderr" >> "$fixture_reports/stderr.log"
            fi
        fi
        printf '%s\t%s\t%s\n' "$fixture" "$status" "$verdict" >> "$fixture_reports/status.tsv"
    done < "$fixture_reports/fixtures.txt"

    # Emit only non-refusal failures on stdout; full JSONL stays in results.jsonl.
    cat "$fixture_reports/failures.jsonl"
    cat "$fixture_reports/stderr.log" >&2
    printf 'Deferred fights: %s refused, %s unexpectedly passed, %s mismatched, %s crashed, %s incomplete\nReports: %s\n' \
        "$refused" "$unexpected_pass" "$mismatched" "$crashed" "$incomplete" "$fixture_reports" \
        > "$fixture_reports/summary.txt"
    cat "$fixture_reports/summary.txt" >&2
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
        printf 'Deferred fights: %s refused, %s unexpectedly passed, %s mismatched, %s crashed, %s incomplete. Complete reports are in the `fixture-verify` artifact.\n' \
            "$refused" "$unexpected_pass" "$mismatched" "$crashed" "$incomplete" >> "$GITHUB_STEP_SUMMARY"
    fi
    if [ "$workers_status" -ne 0 ] || [ "$incomplete" -ne 0 ]; then
        exit 2
    fi
    if [ "$unexpected_pass" -ne 0 ] || [ "$mismatched" -ne 0 ] || [ "$crashed" -ne 0 ]; then
        exit 1
    fi
fi
