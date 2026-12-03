# Unpack a saved workspace archive into a fresh sandbox, before the
# readiness recipe runs: it then finds the repository already there and
# clones nothing, and opencode finds its session to resume.
#
# The archive arrived base64 in __RESTORE_DIR__/archive.b64. Prints RESTORED
# as its last line once unpacked; anything else, or a non-zero exit, is a
# failed restore and the sandbox is not used. Only a finished restore leaves
# the marker file a later resume looks for.
set -euo pipefail
dir='__RESTORE_DIR__'
base64 -d "$dir/archive.b64" > "$dir/archive.tar.gz"
rm -f "$dir/archive.b64"
bytes=$(stat -c %s "$dir/archive.tar.gz")
sha=$(sha256sum "$dir/archive.tar.gz" | cut -d' ' -f1)
if [ "$bytes" != '__BYTES__' ] || [ "$sha" != '__SHA__' ]; then
  echo "MISMATCH $bytes $sha"
  exit 1
fi
mkdir -p '__REPO_DIR__'
tar -xzf "$dir/archive.tar.gz" -C /
rm -rf "$dir"
# Read by a later resume: this instance holds the whole archive.
touch '__RESTORED_MARKER__'
echo RESTORED
