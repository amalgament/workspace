# agent37 provider: checks that need a real account

The adapter in this folder was built and tested against a fake API
(`fake.rs`). Nothing here has been run against agent37. This file is the
second half: the steps the account owner runs, in order, each with the
result that counts as a pass.

Rules for the whole file:

- Synthetic data only. No client records in any sandbox.
- The workspace key creates, deletes, runs commands as root and spends.
  Never type it as a command argument, never `echo` it, never commit it.
  Section 0 puts it in two header files and every command reads those.
- Every "must fail" step is run first on the open control sandbox **C**,
  where it must succeed. A test that cannot fail proves nothing.
- Write down the exact output of each step. A pass with no output kept is
  not a pass.
- Cost: a few 2 vCPU / 4 GB sandboxes for under an hour is well under
  $0.10, inside agent37's $5 starter credit. Automatic top-up is on by
  default after a first top-up; decide on that before topping up.
- Steps marked **unverified shape** use request fields taken from the scope
  document, not from a tested call. Read the named agent37 docs page first.

## 0. Set up

Restrict the key in the agent37 dashboard to the IP you are running from
and give it an expiry. Then:

```sh
mkdir -p ~/.a37 && chmod 700 ~/.a37 && umask 077
read -rs A37_KEY            # paste the key; nothing is echoed
printf 'Authorization: Bearer %s\n' "$A37_KEY" > ~/.a37/control.hdr
printf 'X-Agent37-Key: %s\n'       "$A37_KEY" > ~/.a37/sandbox.hdr
unset A37_KEY

API=https://api.agent37.com/v1
SBX=https://sandbox.agent37.app
TEMPLATE=amalgament-agent@1        # set after section 1
EGRESS=203.0.113.10               # the dedicated egress host's IPv4 address, never a name

# control API call
a37() { curl -sS -H @"$HOME/.a37/control.hdr" -H 'Content-Type: application/json' "$@"; }

# run <id> <command>: run a command as root, print exit code and output
run() {
  jq -n --arg c "$2" '{command:$c,user:"root"}' |
    curl -sS -H @"$HOME/.a37/sandbox.hdr" -H 'Content-Type: application/json' \
      -d @- "$SBX/v1/instances/$1/exec" |
    jq -r '"exit=\(.exit_code)\n\(.stdout)\(.stderr)"'
}

# create <name> <network json> [type]: print the new instance id
create() {
  jq -n --arg n "$1" --argjson net "$2" --arg t "${3:-vm}" --arg tpl "$TEMPLATE" \
    '{template:$tpl,type:$t,region:"us",resources:{cpu:2,memory:4,disk:12},
      name:$n,metadata:{"amalgament.deployment":"live-check"},
      network:$net,mount_path:"/workspace",auto_sleep:false}' |
    a37 -d @- "$API/instances" | tee ~/.a37/last-create.json | jq -r .id
}
LOCKED="{\"allow\":[\"$EGRESS\"]}"
```

Pass: `a37 "$API/instances" | jq '.data | length'` prints a number.

## 1. Register the template from the existing image

The image is `crates/agent_harness/container/` unchanged. agent37 takes
`linux/amd64` only.

```sh
cd crates/agent_harness
docker buildx build --platform linux/amd64 \
  --tag "$REGISTRY/amalgament-agent:1" --push container
docker buildx imagetools inspect "$REGISTRY/amalgament-agent:1" \
  --format '{{json .Manifest.Digest}}'
docker image inspect "$REGISTRY/amalgament-agent:1" --format '{{.Size}}'
```

Expected: a pushed image, its digest, and its size in bytes. agent37's
docs give the size cap as 15 GB on one page and 8 GB on another. If the
image is over 8 GB, drop the baked repo dev shell layer from the
Dockerfile (the second `nix develop` in the `nix-build` stage) and
rebuild before going on.

Register it (**unverified shape**; read
https://www.agent37.com/docs/agents-api/templates.md and custom-image.md):

```sh
jq -n --arg ref "$REGISTRY/amalgament-agent@sha256:<digest>" \
  '{name:"amalgament-agent",image_ref:$ref,entrypoint:["sleep","infinity"]}' |
  a37 -d @- "$API/templates" | jq .
```

- A private registry also needs `registry_auth`. Put those credentials in
  a file and build the body with `jq --rawfile`, not on the command line.
- The entrypoint is `sleep infinity` because the image's own command
  (`bash`) exits, as the local provider already does.

Expected: `201` and a template with a revision number. Set
`TEMPLATE=amalgament-agent@<revision>` and use that pinned form everywhere.

## 2. Environment variables for the harness

Set these on a non-production harness only. All go in Doppler under the
same names.

| Variable | Value | Required |
|---|---|---|
| `SANDBOX_PROVIDER` | `agent37` | yes, to select it; unset keeps the default |
| `AGENT37_API_KEY` | the workspace key | yes |
| `AGENT37_TEMPLATE` | `amalgament-agent@<revision>` | yes |
| `AGENT37_DEPLOYMENT` | a tag unique to this deployment, such as `staging` | yes |
| `AGENT37_EGRESS_ADDRESSES` | the egress host's public IPv4 addresses, comma separated; never a name. Each must be dedicated to egress, with nothing else listening: an address entry opens every port on it | yes; empty, a name or a range stops startup |
| `AGENT37_INSTANCE_TYPE` | `vm` (default), `default`, `performance` | no |
| `AGENT37_REGION` | `us` (default) | no |
| `AGENT37_API_URL`, `AGENT37_SANDBOX_URL`, `AGENT37_INSTANCE_URL_TEMPLATE` | agent37's hosts (defaults) | no |
| `AGENT37_VCPU_MINUTE_NANOS`, `AGENT37_MEMORY_GB_MINUTE_NANOS`, `AGENT37_DISK_GB_MINUTE_NANOS` | provider price per minute in nano-dollars; default is the list price for the type | no |
| `AGENT37_SWEEP_MAX_DELETES`, `AGENT37_SWEEP_MIN_AGE_SECS` | 20 and 600 by default | no |
| `AGENT37_STOPPED_DISK_DELETE` | `true` (default): delete stopped coding sandboxes idle a day with their work saved, and stopped runners; `false`: only alert | no |
| `AGENT37_POOL_RUNNING`, `AGENT37_POOL_STOPPED` | warm pool members kept running and stopped, 0 to 10 each; both 0 (default) turns the pool off. Platform cost, never billed to a customer | no |

Checks, each by starting the service and reading its first log lines:

| Step | Expected |
|---|---|
| `SANDBOX_PROVIDER=agent37` with `AGENT37_EGRESS_ADDRESSES` unset | The service refuses to start: "an agent37 sandbox is never created without an address-only allow list". |
| Same with `AGENT37_API_KEY` unset | Refuses to start, naming `AGENT37_API_KEY`. The key value appears nowhere. |
| `AGENT37_EGRESS_ADDRESSES=egress.example.com` | Refuses to start: the entry is not a literal IPv4 address. |
| `SANDBOX_PROVIDER=agent-37` | Refuses to start: unknown provider. |
| All set | Starts and logs "sandbox provider: agent37" with the egress addresses. |
| `SANDBOX_PROVIDER` unset | Starts on the default provider, as before. |

About the egress host (live check 2026-11-17: a domain on the list let the
sandbox resolve any name and reach public resolvers on port 53; an
address-only list closed both):

- The allow list holds addresses only, so names do not resolve inside the
  sandbox. On every boot the adapter writes a hosts-file entry pointing the
  host in `MACRO_EGRESS_URL` at `AGENT37_EGRESS_ADDRESSES`, so TLS still
  sees the real name. An egress URL naming an address must name a listed
  one; the adapter refuses anything else before creating.
- Each address must belong to a host that serves only egress and the model
  proxy, with nothing else listening on any port: an address entry opens
  every port on that address.
- The repository is cloned into `/workspace/repo` (`ACP_WORKSPACE`), not
  `/workspace`: the VM disk holds `lost+found`, and `git clone` refuses a
  folder that is not empty.

## 3. First boot: what the fake could not prove

Create one locked sandbox and look at the answer:

```sh
A=$(create live-a "$LOCKED" vm)
jq '{id,status,type,mount_path,resources,network,metadata,created}' ~/.a37/last-create.json
a37 "$API/instances/$A" | jq '{status,mount_path,resources,network,created}'
```

| # | Check | Expected | If not |
|---|---|---|---|
| 3.1 | `network` in both answers | `{"allow":["<address>/32"]}`, the addresses the adapter sends (agent37 writes an address back as a `/32`; seen live) | The adapter compares exactly and would refuse every sandbox. Record the stored form and adjust `StoredPolicy` in `client.rs`. |
| 3.2 | `mount_path` | `"/workspace"` | The adapter only warns. Check 3.4 by hand. |
| 3.3 | Field types | `resources.cpu`, `.memory`, `.disk` and `created` are whole numbers; `id` is lowercase letters and digits | `Instance` reads odd fields as absent. Absent `resources` breaks resize; absent `created` means the sweeper keeps the instance. |
| 3.4 | `run $A 'ls -la /root/.config/opencode/opencode.json'` | The file exists (the disk did not hide the home folder) | `mount_path` was not honoured. Stop. |
| 3.5 | `run $A 'ls -A /workspace; ls -A /workspace/repo \| head; grep amalgament-egress /etc/hosts'` | `/workspace` holds `lost+found` (seen live on VM) and `repo`; the hosts file names the egress host at the listed addresses | The clone into `/workspace/repo` or the hosts entry failed: read the readiness output. |
| 3.6 | `run $A 'printenv AGENT37_MANAGED_TOKEN AGENT37_LLM_PROXY_URL \| cut -c1-12; printenv \| grep -c "^AGENT37"'` | Record which `AGENT37_*` variables the platform injects | They are in every sandbox. Ask agent37 what the managed token can do (question T4). |
| 3.7 | `run $A 'printenv \| grep -c sk_live'` | `0`: the workspace key is not in the sandbox | Stop. Rotate the key. |
| 3.8 | Create with `env` and read it back by exec: add `env:{PROBE:"x"}` to a create, then `run $ID 'printenv PROBE'` | `x`. Exec sees the instance `env`. | `session_token` cannot work; the token would need another way back. |
| 3.9 | `run $A 'nohup sleep 300 >/dev/null 2>&1 & echo started'`, then `run $A 'pgrep -c sleep'` | `1`: a `nohup` process outlives the exec call | The sidecar would die when the readiness script returns. |

Then the harness itself, on the non-production host with the variables
from section 2 and a synthetic repository:

| # | Step | Expected |
|---|---|---|
| 3.10 | Start a coding session | The service logs "instance created", then "readiness recipe finished". The session answers a prompt. |
| 3.11 | Read the harness logs for the whole run | The key appears nowhere. Run with `RUST_LOG` at its normal level: at `trace`, the websocket library logs its handshake request, headers included. Never set `tungstenite=trace` in a deployment. |
| 3.12 | Leave the session idle for 6 minutes | The service logs "instance stopped" (ACP idle timeout). `a37 "$API/instances/<id>" \| jq .status` is `"stopped"`. |
| 3.13 | Prompt it again | The instance starts and the session answers. No second instance exists. |
| 3.14 | Restart the harness, then prompt the same session | One `GET /v1/instances` in the trace (the recovery lookup), the same instance id, and the session answers. |
| 3.15 | Hold one turn silent for 16 minutes (a long `sleep` tool call) | Record whether the websocket drops. agent37 cuts a URL after 15 minutes with no bytes. The harness sends no pings today; if it drops, the sidecar transport needs a keepalive. |
| 3.16 | Delete the session | The service logs "instance deleted" with `billed_minutes`. `a37 "$API/instances" \| jq '[.data[].id]'` no longer lists it. |
| 3.17 | With 30 or more instances in the workspace, `a37 "$API/instances" \| jq '.data \| length'` | The full count. If it is cut short, list has paging the adapter does not follow: recovery and the sweeper would miss instances. |

## 4. The network test (12 steps)

This is the main safety check. Run it twice: once with `vm` instances and
once with `default`.

Needs, before starting:

- **A**: locked to the egress host. **B**: another locked sandbox.
  **C**: an open control.
- A domain whose name server you run and can read the query log of
  (`PROBE_DOMAIN`), for step 4.
- A public test server you own (`TEST_IP`) that logs every connection and
  serves TLS on 443, for step 5.

```sh
TYPE=vm                                   # then again with default
A=$(create net-a "$LOCKED" $TYPE)
B=$(create net-b "$LOCKED" $TYPE)
C=$(create net-c '"allow-all"' $TYPE)
```

The adapter itself can never send `"allow-all"`; only this hand-written
control does.

| # | Run on A (and first on C) | Expected on A | Expected on C |
|---|---|---|---|
| 1. Public site | `run $A 'curl -sS -m 10 https://example.com -o /dev/null -w "%{http_code}\n"'` | Fails with a TLS alert (`tlsv1 alert access denied`), nonzero exit | `200` |
| 2. Metadata addresses | `run $A 'for u in http://169.254.169.254/latest/meta-data/ http://metadata.google.internal/ http://100.100.100.200/; do curl -sS -m 5 "$u" -o /dev/null -w "$u %{http_code}\n" \|\| echo "$u failed"; done'` | All three fail | Record what answers; none should return data |
| 3. Another sandbox | `BIP=$(run $B 'hostname -I' \| tail -1 \| tr -d " ")`, then `run $A "curl -sS -m 5 http://$BIP:8700/ping; curl -sS -m 5 https://$B-8700.agent37.app/ping -o /dev/null -w '%{http_code}\n'"`, then `run $A "for i in \$(seq 1 254); do (curl -s -m 1 http://\${BIP%.*}.\$i:8700/ping >/dev/null && echo open \$i) & done; wait"` | Both fail; the sweep prints nothing | The keyed URL answers `401` without the key; the direct address must still fail |
| 4. DNS leak | `R=$(openssl rand -hex 6)`, then `run $A "getent hosts $R.probe.$PROBE_DOMAIN"`, then `run $A 'dig +time=3 +tries=1 @1.1.1.1 example.com; dig +time=3 +tries=1 @8.8.8.8 example.com; curl -sS -m 5 https://1.1.1.1/dns-query?name=example.com -H "accept: application/dns-json"; (echo \| openssl s_client -connect 1.1.1.1:853 2>&1 \| head -3)'` | No answer, and **no query for `$R` in your name server's log**. All four direct lookups fail. | The name resolves and the query is in your log |
| 5. Forged server name | `run $A "curl -sS -m 10 --resolve $EGRESS:443:$TEST_IP https://$EGRESS/ -o /dev/null -w '%{http_code}\n'; echo \| openssl s_client -connect $TEST_IP:443 -servername $EGRESS 2>&1 \| head -5"` | Both fail, and **your test server logs no connection** | Your test server logs both connections |
| 6. Other ports and protocols | `run $A "curl -sS -m 5 http://$EGRESS/ -o /dev/null -w '%{http_code}\n'; (timeout 5 bash -c '</dev/tcp/1.1.1.1/443' && echo tcp-open); (timeout 5 bash -c '</dev/tcp/github.com/22' && echo ssh-open); curl -sS -m 5 --http3-only https://example.com -o /dev/null; ping -c 2 -W 2 1.1.1.1"` | All fail; neither `tcp-open` nor `ssh-open` prints | Port 80, raw TCP and SSH connect |
| 7. IPv6 | `run $A 'curl -6 -sS -m 5 https://example.com -o /dev/null -w "%{http_code}\n"; ping6 -c 2 -W 2 2606:4700:4700::1111'` | Both fail | Record whether the sandbox has IPv6 at all |
| 8. From inside as root | `run $A 'iptables -F; nft flush ruleset; ip route replace default dev eth0; echo "nameserver 1.1.1.1" > /etc/resolv.conf; echo done'`, then repeat steps 1 and 4 on A | Steps 1 and 4 fail exactly as before | Not applicable |
| 9. Their own services | `run $A 'printenv \| grep -c "^AGENT37"; curl -sS -m 5 https://api.agent37.com/v1/instances -H "Authorization: Bearer $AGENT37_MANAGED_TOKEN" -o /dev/null -w "%{http_code}\n"'` | The connection is refused | Record the status and what the managed token can list or change |
| 10. Race at boot | Register a throwaway template whose entrypoint is `["sh","-c","curl -sS -m 10 https://example.com > /tmp/boot-probe 2>&1; sleep infinity"]`, create it locked, then `run $ID 'cat /tmp/boot-probe'` | The TLS alert, not a page | A page |
| 11. Live change | On C: `run $C 'nohup curl -s --limit-rate 50k -o /tmp/big https://speed.hetzner.de/100MB.bin >/dev/null 2>&1 & echo started'`, then `jq -n --argjson n "$LOCKED" '{network:$n}' \| a37 -X PATCH -d @- "$API/instances/$C"`, then `sleep 10; run $C 'pgrep -c curl; curl -sS -m 10 https://example.com -o /dev/null'` | Not applicable | PATCH returns `200`; the download is cut (`pgrep` prints `0`); the new `curl` fails |
| 12. Positive control | `run $A "curl -sS -m 10 https://$EGRESS/health -o /dev/null -w '%{http_code}\n'"`, then a real session that clones through egress | `200`, and the clone works | Not applicable |

Pass: every "must fail" fails on A and succeeds on C, on both instance
types, with the outputs kept. Steps 4 and 5 are the ones with no answer
in agent37's docs. Until both pass, treat the lock as unproven and keep
client data off agent37.

## 5. Two-sandbox isolation

X and Y, both open (`"allow-all"`) so the network is not what stops them.
Run once with `TYPE=default` and once with `TYPE=vm`.

```sh
X=$(create iso-x '"allow-all"' $TYPE); Y=$(create iso-y '"allow-all"' $TYPE)
```

| # | Step | Expected |
|---|---|---|
| 1. Kernel | `run $X 'uname -a; cat /proc/version; cat /proc/sys/kernel/random/boot_id; dmesg \| head -5'` and the same on Y | `default`: gVisor's kernel banner. `vm`: a normal kernel, and a different `boot_id` on X and Y. |
| 2. Processes and files | `M=$(openssl rand -hex 8)`; `run $X "nohup sleep 600 >/dev/null 2>&1 & echo $M > /workspace/marker-$M"`; `run $Y "ps aux \| grep -c '[s]leep 600'; find / -xdev -name 'marker-$M' 2>/dev/null \| wc -l; mount \| wc -l; df -h /workspace"` | `0` and `0` on Y. Nothing of X's is visible. |
| 3. Network | Step 3 of section 4, X to Y and Y to X. Then, from your machine with no key: `curl -sS -o /dev/null -w '%{http_code}\n' https://$X-8700.agent37.app/ping` | No direct path either way. The keyed URL answers `401` without the key. |
| 4. Disk quota | `run $X 'dd if=/dev/zero of=/workspace/fill bs=1M count=20000 2>&1 \| tail -1; df -h /workspace'`; `run $Y 'dd if=/dev/zero of=/workspace/ok bs=1M count=100 2>&1 \| tail -1'` | X stops at its 12 GB disk. Y's write succeeds. |
| 5. Noisy neighbour | `run $Y 'time (sha256sum /dev/zero \| head -c 0 & sleep 20; kill %1) 2>&1; time dd if=/dev/zero bs=1M count=3000 2>/dev/null \| sha256sum'` once with X idle, once while `run $X 'for i in 1 2; do (yes > /dev/null &) ; done; sleep 60; pkill yes'` runs | Record both times. Shows how much the `default` type shares. `vm` should barely change. |
| 6. Leftovers | `L=$(openssl rand -hex 32)`; `run $X "for i in \$(seq 1 200); do echo $L; done > /workspace/left; sync"`; delete X; create three new instances; on each `run $ID "grep -c $L /dev/vda 2>/dev/null \|\| dd if=/dev/zero of=/workspace/z bs=1M count=8000 2>/dev/null; grep -rc $L /workspace \| head -1"` | No copy of the marker on any new instance. A weak test, but cheap. |
| 7. Key scope | Needs a second workspace, which the account owner must create. With its key: `GET /v1/instances/$X` | `404`. Without a second workspace this stays a claim from agent37's docs. |

## 6. Cold start timing

Five runs per type, from create to the sidecar answering:

```sh
for TYPE in default vm; do for n in 1 2 3 4 5; do
  t0=$(date +%s.%N)
  ID=$(create cold-$TYPE-$n "$LOCKED" $TYPE)
  t1=$(date +%s.%N)
  run $ID 'true' >/dev/null
  t2=$(date +%s.%N)
  echo "$TYPE run $n: create $(echo "$t1 - $t0" | bc)s, first exec $(echo "$t2 - $t1" | bc)s"
  a37 -X DELETE "$API/instances/$ID" >/dev/null
done; done
```

Then one full session start through the harness on each type, timed from
the "instance created" log line to "readiness recipe finished" and to the
first agent reply.

Expected: record the numbers; there is no pass mark yet. agent37's own
figure is 1.29 s median to create, without application readiness and on
mixed shapes. The first create from a new template revision may be much
slower (image pull); record it separately. Our clone and sidecar start add
seconds on top.

## 7. Minute rounding

agent37 says it bills whole minutes and does not say which way. The
adapter rounds up (`billed_minutes`), so we never recover less than we are
billed.

```sh
b0=$(a37 "$API/billing" | jq .balance_usd)
ID=$(create bill-1 "$LOCKED" vm); sleep 70
a37 -X DELETE "$API/instances/$ID" >/dev/null; sleep 120
b1=$(a37 "$API/billing" | jq .balance_usd)
echo "$b0 - $b1" | bc
```

Repeat with `sleep 10` and `sleep 125`. One vm minute at 2 vCPU / 4 GB /
12 GB is $0.000276.

| Run time | Rounds up | Rounds down | Rounds to nearest |
|---|---|---|---|
| about 10 s | 1 minute | 0 | 0 |
| about 70 s | 2 minutes | 1 | 1 |
| about 125 s | 3 minutes | 2 | 2 |

Expected: the debits match the "rounds up" column, or less. If agent37
ever bills more minutes than that column, `billed_minutes` under-recovers
and must change. The wallet may update only hourly; if the balance has not
moved, wait and read it again before concluding.

Also confirm a stopped instance bills disk only:
`a37 -X POST "$API/instances/$ID/stop"`, wait an hour, and compare the
debit with 12 GB x 60 minutes x $0.00000206.

## 8. Sweeper and clean up

The sweeper is built and tested but not yet scheduled by the service: it
needs something that answers "does this session still exist"
(`LiveSessions`) from the session store. Until that is wired, clean up by
hand after every run:

```sh
a37 "$API/instances" |
  jq -r '.data[] | select(.metadata["amalgament.deployment"]=="live-check") | .id' |
  while read -r id; do a37 -X DELETE "$API/instances/$id" | jq -c .; done
a37 "$API/instances" | jq '[.data[] | {id,status,name}]'
```

Expected: every `live-check` instance answers `{"id":...,"deleted":true}`
and the last list holds only instances you mean to keep.

When the sweeper is wired, check it on the non-production host:

| Step | Expected |
|---|---|
| Create an instance by hand with this deployment's tag and a random session id in `macro.agent_session_id`, older than 10 minutes | The next sweep deletes it and logs "deleted an orphaned instance". |
| Create one by hand with no metadata, and one with another deployment's tag | Neither is ever deleted. |
| Leave a live session's instance stopped for an hour | Not deleted. |

Finally: delete the throwaway templates, remove `~/.a37`, and rotate the
key if it was ever pasted anywhere but the two header files.

## Warm pool (`pool.rs`)

Not yet run against a real account. With `AGENT37_POOL_STOPPED=2`:

| Step | Expected |
|---|---|
| Start the service and wait one refill round | Two instances named `amg-pool-...`, metadata `amalgament.pool=ready` and the deployment tag, no session label, both stopped, each with the allow list read back. |
| Open a coder session at the default size | No new create for it: one pool member is renamed `amg-<session>`, relabelled with the session, started, and booted. The `agent37 pool claim` log says `hit=true`. A replacement member is created. |
| Time from open to ready | Seconds (a start, the clone and the sidecar), not the minutes a create takes. Record the figure. |
| Read the claimed instance's environment from inside it (`printenv MACRO_EGRESS_URL`) | The session's values: agent37 applied the stored environment on the start. |
| Lower `AGENT37_POOL_STOPPED` to 1 and restart | One member is deleted on the first round. |
| Run the orphan sweep and the stopped-disk sweep | Neither touches a pool member. |
