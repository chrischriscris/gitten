#!/usr/bin/env bash
# The rules in AGENTS.md and the docs it points to that a grep can hold,
# held by a grep.
#
#   ./dev lint        or   tools/lint.sh
#
# A rule written only as prose is a rule every new contributor — and every
# agent — has to read, remember and apply, and each of these has been broken
# at least once on the way to being written down. Here they cost nothing to
# keep: the pre-commit hook and ./check.sh both run this, and it finishes in
# well under a second.
#
# Each failure says which rule, where, and what to do instead, because the
# reader is as likely to be an agent mid-task as a person. Exits non-zero on
# any failure. Add a rule here when a sentence in AGENTS.md can be checked
# mechanically; leave it out when the check would need judgement.
set -uo pipefail
cd "$(dirname "$0")/.."

CRATES=(app cli core git gui tui web)
FAILED=0

# fail <rule> <what to do instead> <hits...>
fail() {
  local rule=$1 fix=$2
  shift 2
  printf '\033[31m✗ %s\033[0m\n' "$rule"
  printf '%s\n' "$@" | sed 's/^/    /'
  printf '  → %s\n\n' "$fix"
  FAILED=1
}

# Source lines only: a doc comment that *names* a forbidden thing — and
# several do, to explain why it is forbidden — is not a use of it.
code() { # code <pattern> <paths...>
  local pattern=$1
  shift
  grep -rnE --include='*.rs' "$pattern" "$@" 2>/dev/null \
    | grep -vE '^[^:]+:[0-9]+:\s*//'
}

# 1. `core` has no dependencies, including dev-dependencies. Its examples live
#    in app/ so tests need nothing but std.
deps=$(awk '
  /^\[/ { in_deps = ($0 ~ /^\[(dev-|build-)?dependencies\]$/) ; next }
  in_deps && $0 !~ /^[[:space:]]*(#|$)/ { print }
' core/Cargo.toml)
[ -n "$deps" ] && fail "core/ has a dependency" \
  "core compiles in a second and tests with no window because it has none (AGENTS.md, \"The one architectural rule\"). Write it in core, or put the code that needs the crate in app/ or git/." \
  "$deps"

# 2. No platform conditionals. Linux is the check that nothing was written badly.
hits=$(code 'cfg\((not\()?target_os' "${CRATES[@]}")
[ -n "$hits" ] && fail "a cfg(target_os) in the tree" \
  "Find the portable mechanism (AGENTS.md, \"macOS first, Linux never ruled out\"); a binary found on PATH, OSC 52, GPUI's own platform layer. If there truly is none, that is a decision for the human, not a cfg." \
  "$hits"

hits=$(grep -nE '^\s*(objc|objc2|cocoa|core-foundation|core-graphics)\b' */Cargo.toml 2>/dev/null)
[ -n "$hits" ] && fail "a macOS-only crate in a manifest" \
  "GPUI already wraps the platform; reach it through GPUI (AGENTS.md, \"macOS first, Linux never ruled out\")." \
  "$hits"

# 3. Git output is bytes. Latin-1 author names are real and git/git panics it.
hits=$(code 'read_to_string' git/src)
[ -n "$hits" ] && fail "read_to_string in the git layer" \
  "Read bytes and String::from_utf8_lossy (AGENTS.md, \"Never read_to_string anything from git\"). One bad byte must never hide a repository." \
  "$hits"

# 4. A test module's `use super::*` under a parent that globs gpui shadows the
#    builtin #[test] with gpui's macro, which recurses to the limit.
hits=""
for f in $(grep -rlE '^use gpui::\*;' gui/src 2>/dev/null); do
  h=$(grep -nE '^\s*use super::\*;' "$f" | sed "s|^|$f:|")
  [ -n "$h" ] && hits="$hits$h"$'\n'
done
hits=${hits%$'\n'}
[ -n "$hits" ] && fail "use super::* in a test module beside use gpui::*" \
  "Import the names the test uses: use super::{a, b} (docs/gpui-notes.md, \"Five traps\")." \
  "$hits"

# 5. GPUI is pinned by Cargo.lock alone. A rev in the manifest splits the Zed
#    tree into two source variants and compiles GPUI twice.
hits=$(grep -nE 'zed-industries/zed.*\brev\s*=' gui/Cargo.toml 2>/dev/null)
[ -n "$hits" ] && fail "a rev on a GPUI dependency" \
  "Remove it; the lockfile is the pin. Bump GPUI with cargo update -p gpui -p gpui-component and match rust-toolchain.toml (AGENTS.md, \"GPUI is pinned only by Cargo.lock\")." \
  "$hits"

# 6. A client file that grows past 3,000 lines is two files sharing one name.
#    `gui/src` has no exemptions; the files in other crates that predate the
#    rule are listed by name here rather than split as part of shell work.
hits=""
while IFS= read -r f; do
  n=$(wc -l < "$f")
  [ "$n" -gt 3000 ] || continue
  case "$f" in
    app/src/act.rs|core/src/command.rs|core/src/differ.rs|git/src/lib.rs|tui/src/main.rs)
      continue
      ;;
  esac
  hits="$hits$f: $n lines"$'\n'
done < <(find . -name '*.rs' -not -path './target/*' -not -path './.git/*' | sed 's|^\./||' | sort)
hits=${hits%$'\n'}
[ -n "$hits" ] && fail "a .rs file over 3,000 lines" \
  "Split it by concern. gui/src has no exemptions; oversized files in other crates that predate the rule are exempt by name in tools/lint.sh." \
  "$hits"

# 7. Docs point at files that exist. A dead path is worse than none: the
#    reader follows it and finds nothing, and a rename leaves the doc behind.
#    Only repo files count — a crate-relative `views/diff.rs` or a module
#    table's `align.rs` resolves if some path ends in it, and `plans/` is
#    historical and skipped.
docs=(AGENTS.md CLAUDE.md)
while IFS= read -r f; do docs+=("$f"); done < <(find docs -type f -name '*.md' | sort)
repo_files=$(git ls-files --cached --others --exclude-standard 2>/dev/null \
  | grep -E '\.(rs|md|toml|sh)$' || true)
if [ -z "$repo_files" ]; then
  repo_files=$(find . -path ./target -prune -o -path ./.git -prune -o \
    -type f \( -name '*.rs' -o -name '*.md' -o -name '*.toml' -o -name '*.sh' \) \
    -print | sed 's|^\./||')
fi
records=$(awk '
  {
    rest = $0
    while (match(rest, /`[^`]+`/)) {
      next_rest = substr(rest, RSTART + RLENGTH)
      span = substr(rest, RSTART + 1, RLENGTH - 2)
      s = span
      while (match(s, /[A-Za-z0-9_.\/~<>*{}$-]+/)) {
        tok = substr(s, RSTART, RLENGTH)
        if (tok ~ /[A-Za-z0-9_].*\.(rs|md|toml|sh)$/)
          print FILENAME "\t" FNR "\tcode\t" tok
        s = substr(s, RSTART + RLENGTH)
      }
      rest = next_rest
    }
    rest = $0
    while (match(rest, /\]\([^)]+\)/)) {
      next_rest = substr(rest, RSTART + RLENGTH)
      target = substr(rest, RSTART + 2, RLENGTH - 3)
      sub(/[[:space:]].*/, "", target)
      print FILENAME "\t" FNR "\tlink\t" target
      rest = next_rest
    }
  }
' "${docs[@]}" 2>/dev/null)
hits=""
dir=.
cur=""
while IFS=$'\t' read -r doc line kind tok; do
  if [ "$doc" != "$cur" ]; then
    cur=$doc
    dir=.
    case "$doc" in */*) dir=${doc%/*} ;; esac
  fi
  [ -z "$tok" ] && continue
  case "$tok" in
    *://*|//*|*'*'*|*'<'*|*'{'*|*'}'*|*'$'*|*'~'*) continue ;;
  esac
  if [ "$kind" = link ]; then
    case "$tok" in
      '#'*|'mailto:'*) continue ;;
    esac
    target=${tok%%#*}
    target=${target%%\?*}
    case "$target" in
      *.rs|*.md|*.toml|*.sh) ;;
      *) continue ;;
    esac
    [ -e "$dir/$target" ] && continue
    hits="$hits$doc:$line: link $target"$'\n'
    continue
  fi
  case "$tok" in
    ./*)
      { [ -e "$tok" ] || [ -e "$dir/$tok" ]; } && continue
      hits="$hits$doc:$line: $tok"$'\n'
      ;;
    ../*)
      [ -e "$dir/$tok" ] && continue
      hits="$hits$doc:$line: $tok"$'\n'
      ;;
    /*|~*) ;;
    plans/*|gitten.toml) ;;
    *)
      case $'\n'"$repo_files"$'\n' in
        *$'\n'"$tok"$'\n'*|*"/$tok"$'\n'*) ;;
        *) hits="$hits$doc:$line: $tok"$'\n' ;;
      esac
      ;;
  esac
done <<< "$records"
hits=${hits%$'\n'}
[ -n "$hits" ] && fail "a doc points at a file that does not exist" \
  "Point the sentence at the file that holds it now, or reword it; a path in backticks or a link must be real (docs/README.md, \"Write what is\")." \
  "$hits"

if [ "$FAILED" -eq 0 ]; then
  printf '\033[2mlint: clean\033[0m\n'
fi
exit "$FAILED"
