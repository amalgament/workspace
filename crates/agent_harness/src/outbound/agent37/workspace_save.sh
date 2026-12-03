# Pack what a coding sandbox holds that a fresh one would not, so the
# sandbox can be deleted while idle and rebuilt from this archive on the
# next prompt (owner rule, 2026-12-02: a sandbox bills only while someone is
# using it).
#
# Packed: the repository with its .git (every branch, stash, uncommitted and
# untracked change), opencode's data (the agent's own session, which the
# next attach resumes), and git's global config (the egress credential
# helper). Not packed, so lost: files git ignores (build output and
# dependencies, which a build recreates) and anything else outside these.
#
# Prints, as its last line, ARCHIVE <bytes> <sha256> <parts>, or TOOBIG
# <bytes> when the archive is over the cap. The parts are numbered from
# part.0000 in __SAVE_DIR__.
set -euo pipefail
repo='__REPO_DIR__'
dir='__SAVE_DIR__'
rm -rf "$dir"
mkdir -p "$dir"
tarball="$dir/archive.tar"
# Any tar warning (a file changed or vanished while it was read) fails the
# save: the sandbox is then stopped as before, never deleted on a snapshot
# that may be inconsistent.
if [ -d "$repo/.git" ]; then
  list="$dir/files"
  printf '%s\0' .git > "$list"
  # Tracked files deleted in the working tree are dropped from the list
  # first, so a read failure always means something went wrong.
  git -c safe.directory='*' -C "$repo" ls-files -z --cached --others --exclude-standard |
    while IFS= read -r -d '' file; do
      if [ -e "$repo/$file" ] || [ -L "$repo/$file" ]; then
        printf '%s\0' "$file"
      fi
    done >> "$list"
  tar --null -C "$repo" --transform 'flags=r;s|^|__REPO_MEMBER__/|' -cf "$tarball" -T "$list"
  rm -f "$list"
else
  tar -cf "$tarball" -T /dev/null
fi
for path in root/.local/share/opencode root/.local/state/opencode root/.gitconfig; do
  if [ -e "/$path" ]; then
    tar -C / -rf "$tarball" "$path"
  fi
done
gzip -1 "$tarball"
archive="$tarball.gz"
bytes=$(stat -c %s "$archive")
if [ "$bytes" -gt __MAX_BYTES__ ]; then
  rm -rf "$dir"
  echo "TOOBIG $bytes"
  exit 0
fi
sha=$(sha256sum "$archive" | cut -d' ' -f1)
split -b __PART_BYTES__ -d -a 4 "$archive" "$dir/part."
rm -f "$archive"
parts=$(find "$dir" -maxdepth 1 -name 'part.*' | wc -l)
echo "ARCHIVE $bytes $sha $parts"
