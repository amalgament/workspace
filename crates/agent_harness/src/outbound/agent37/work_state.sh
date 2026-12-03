# Whether the work in the sandbox's repository is saved back: prints SAVED
# when nothing in the repository exists only here, UNSAVED when something
# does, and UNKNOWN when it cannot tell. Always exits 0; the harness reads
# only the last line, and reads UNKNOWN as unsaved.
#
# Unsaved is any of: an uncommitted or untracked change, a stash entry, a
# local branch with no upstream, a branch with commits its upstream lacks,
# or a commit reachable from no branch or remote (a detached HEAD). A fresh
# repository with no commits and nothing in it is saved: nothing to lose.
#
# Not checked, and lost when the sandbox is deleted: files outside this
# repository and files git ignores.
repo='__REPO_DIR__'
g() { git -c safe.directory='*' -C "$repo" "$@"; }
if ! g rev-parse --git-dir >/dev/null 2>&1; then
  echo UNKNOWN
  exit 0
fi
if ! status=$(g status --porcelain 2>/dev/null); then
  echo UNKNOWN
  exit 0
fi
if [ -n "$status" ]; then
  echo UNSAVED
  exit 0
fi
if ! stashes=$(g stash list 2>/dev/null); then
  echo UNKNOWN
  exit 0
fi
if [ -n "$stashes" ]; then
  echo UNSAVED
  exit 0
fi
if ! branches=$(g for-each-ref --format='%(refname:short) %(upstream:short)' refs/heads 2>/dev/null); then
  echo UNKNOWN
  exit 0
fi
while read -r branch upstream; do
  [ -z "$branch" ] && continue
  if [ -z "$upstream" ]; then
    echo UNSAVED
    exit 0
  fi
  if ! ahead=$(g rev-list "$upstream..$branch" 2>/dev/null); then
    echo UNKNOWN
    exit 0
  fi
  if [ -n "$ahead" ]; then
    echo UNSAVED
    exit 0
  fi
done <<BRANCHES
$branches
BRANCHES
if g rev-parse --verify -q HEAD >/dev/null 2>&1; then
  if ! loose=$(g rev-list HEAD --not --branches --remotes 2>/dev/null); then
    echo UNKNOWN
    exit 0
  fi
  if [ -n "$loose" ]; then
    echo UNSAVED
    exit 0
  fi
fi
echo SAVED
