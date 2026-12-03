# Point the egress host's name at its addresses, idempotently.
#
# Run by the agent37 adapter before the readiness recipe, on every boot and
# resume. The sandbox's allow list holds addresses only, so names do not
# resolve inside it; this hosts-file entry is how it finds the egress host.
# The adapter replaces __EGRESS_ADDRESSES__ with the checked IPv4 addresses
# from AGENT37_EGRESS_ADDRESSES. The name comes from MACRO_EGRESS_URL in the
# sandbox environment, which the harness wrote at create.
set -e

marker='# amalgament-egress'
# A test points this at a scratch file; in a sandbox it is always /etc/hosts.
hosts_file="${EGRESS_HOSTS_FILE:-/etc/hosts}"
host="${MACRO_EGRESS_URL#*://}"
host="${host%%/*}"
host="${host%%:*}"
host="$(printf '%s' "$host" | tr 'A-Z' 'a-z')"

case "$host" in
  '' | *[!a-z0-9.-]*)
    echo "the egress host in MACRO_EGRESS_URL is missing or not a plain name" >&2
    exit 1
    ;;
  *[!0-9.]*) ;;
  *)
    # An address needs no name. It is on the allow list or the harness
    # refused the sandbox before creating it.
    exit 0
    ;;
esac

entries="$(mktemp)"
grep -v -- " $marker\$" "$hosts_file" >"$entries" || true
for address in __EGRESS_ADDRESSES__; do
  printf '%s %s %s\n' "$address" "$host" "$marker" >>"$entries"
done
# Rewritten in place, not moved over: /etc/hosts may be a mount.
cat "$entries" >"$hosts_file"
rm -f "$entries"
