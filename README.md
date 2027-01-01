# agent-angel

Agent Angel supervises scientific workloads on Linux. Use the `a2` CLI to submit
and manage runs. The same binary runs as the `angeld` user service on each node.
The agent and its workload share a VM. The `angel-hub` service coordinates nodes
and wakes agents when a run needs attention.

## Installation

[Instrukcja po polsku — instalacja na GPU i rozwiązywanie problemów](INSTALL.pl.md)

### Install a node from an existing checkout

On Linux with Bash, Make, stable Rust and Bubblewrap, paste this block in the
repository root as your regular user. For a fresh machine, start with
[Prerequisites](#prerequisites). For a standalone test, use
[Run a local Hub and node](#run-a-local-hub-and-node).

A fresh install connects to `http://angel.homestack.app:8080`. Upgrades keep
your configured Hub. To select a different Hub, replace `make install` below
with `make install HUB_URL=https://your-hub.example`.

```bash
make install && {
  export PATH="$HOME/.local/bin:$PATH"
  grep -qxF 'export PATH="$HOME/.local/bin:$PATH"' ~/.bashrc 2>/dev/null ||
    printf '\n%s\n' 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
  command -v a2
  a2 --help
  systemctl --user is-active angeld
  a2 doctor
  a2 node list
}
```

You can now run **`a2` from any directory**. The block adds `~/.local/bin`
to this shell and saves the export in `~/.bashrc` for future Bash sessions.
`make install` first fast-forwards the current branch from its Git upstream
(`git pull --ff-only`), then builds and installs `a2` and `angeld` in
`~/.local/bin`, refreshes the agent skill and enables and starts or restarts
the `angeld` user service. Existing configuration is preserved unless a new
Hub URL is supplied. Run the same command for upgrades. A failed Git update
stops installation. Use `make install-local` for an intentional build of the
current checkout without fetching, such as a detached release tag.

Expect `active` and `true` for `angeld`, `hub`, `systemd`, `bwrap` and
`cgroups`. Run `a2 doctor --verify-sandbox` to test workload isolation.
If the node is `PENDING`, have the Hub operator verify the ID from
`~/.local/state/agent-angel/node_id` and run `a2 node approve ID`.
Wait for `APPROVED` before submitting work.

### Upgrade a busy node

Run `make install` as usual. On an idle node it installs immediately. On a
busy node it schedules a private copy of the new binary in the systemd user
service `angeld-update.service` and returns. **Scheduled** means the old
daemon is still supervising the running jobs. You can close the terminal.
Keep the systemd user manager running until the update finishes.

The updater holds new queue starts while active jobs finish, including
paused jobs. You can still stop or unpause them. Unqueued work can extend
the wait. The old daemon finishes reading the logs and recording the exit
status. It then briefly blocks submissions while the installer validates
the saved queue and restarts the service. Retry a submission that reports
an update in progress. The new daemon restores the saved order and any
manual queue holds. There is no need to resubmit pending jobs.

For the first upgrade from a daemon without handover support, the updater
waits for the entire queue to drain. Avoid new submissions during this
first upgrade. Changing `HUB_URL` also requires the old queue to drain and
the old Hub to receive pending events.

```sh
systemctl --user status angeld-update.service
journalctl --user -fu angeld-update.service
# Cancel while the updater is still waiting. Dispatch resumes automatically.
systemctl --user stop angeld-update.service
```

The update service is transient. After it exits, check its journal with
`journalctl --user -u angeld-update.service -n 30` and run `a2 doctor`.
If the user manager stops or the host reboots during the wait, run
`make install` again. A failed scheduling attempt leaves the installation
untouched. If systemd rejects the restart, the installer restores the
previous files and requests a start of the previously active service.

`make install-local` uses the same upgrade mechanism without pulling Git
changes. Direct `a2 install --yes` fails fast on a busy node. Add `--defer`
for the background service or `--wait` to wait in the foreground.

### Prerequisites

Use a Linux account with a systemd user manager, cgroups v2 with CPU, memory
and PID controllers delegated to the user, and user namespaces enabled.
Install [stable Rust and Cargo](https://rustup.rs/). On Debian or Ubuntu,
install the build tools and Bubblewrap and clone the repository.

```sh
sudo apt update
sudo apt install git build-essential pkg-config bubblewrap
git clone https://github.com/hipotures/agent-angel.git
cd agent-angel
```

Continue with [node installation](#install-a-node-from-an-existing-checkout)
or the local test below.

### Run a local Hub and node

From the repository root, build the Hub and the
[example runner](crates/angel-node/examples/runner.rs).

```sh
cargo build --locked --release -p angel-hub
cargo build --locked --release -p angel-node --example runner
```

Start a local test Hub in one terminal. This setup works without AI accounts.

```sh
mkdir -p "$HOME/.local/state/agent-angel"
A2_DB="$HOME/.local/state/agent-angel/angel.db" \
A2_BIND=127.0.0.1:8080 A2_AUTO_APPROVE_CIDRS=127.0.0.1/32 \
target/release/angel-hub
```

Open the [local dashboard](http://127.0.0.1:8080/). Leave the Hub running.
In a second terminal, return to the repository root, install the node and
submit the example workload.

```sh
make install HUB_URL=http://127.0.0.1:8080
export PATH="$HOME/.local/bin:$PATH"
a2 doctor --verify-sandbox
a2 node list
mkdir -p trial
cp target/release/examples/runner trial/
printf '%s\n' 'Verify that all 60 experiments finish.' > trial/memo.md
a2 submit --session-dir trial --memo memo.md --profile cpu-strict --no-wake -- ./runner
a2 status --all
```

Codex can use its detected account ID. To select a specific Agent Accounts
profile, set `A2_ACCOUNT` to its profile ID.
A wake-enabled submission binds to the calling console's `HERDR_PANE_ID`
(or `TMUX_PANE`). For Herdr, A2 uses that pane's registered agent type and
detects the account from the matching foreground process and its agent-specific
configuration. Herdr's agent registry reports the type, while account identity
comes from the agent. If the account cannot be uniquely resolved, set
`A2_ACCOUNT` or pass `--account` with the Agent Accounts profile ID.
For wake delivery, A2 preserves a unique existing Herdr pane label or assigns
one such as `a2-codex-12345678-abc` to an unnamed pane. All sessions submitted
from that pane share its label. If the pane is recreated, restore its exact
label and start the same agent type there. A2 looks up the current pane ID
by label on each wake attempt. A missing or ambiguous label leaves the wake
queued. Earlier runs recorded only by pane ID keep using that ID.
Use `a2 doctor --json` inside each agent pane to inspect the detected pane,
agent and account. Installation can be run from an ordinary shell.
For Antigravity (`agy`), A2 reads the signed-in email from `agy login --status`
using the agent process account environment. The Hub matches the email to the
Antigravity provider in Agent Accounts. If that profile has no account identity,
its display name can be the exact email address. Set `A2_AGENT` to `codex`, `claude`,
`gemini`, `agy` or `antigravity` if
automatic agent detection is unavailable. A conflicting Herdr agent is rejected.
Omit `--no-wake` to receive a wakeup in the calling pane. Do not pass
`--reset-session` by default: after the calling pane goes idle, it sends
`/clear` (or `/new` for Codex) to that same pane. Only use it when you
explicitly want to clear the submitting pane's conversation—such as long
autonomous runs (an hour or more) with a large context, where waking after
prompt cache expiry would re-send and re-cache the whole thread at full
input-token price instead of cache-read price (often up to ~10× more
expensive)—and reload state from `memo.md`, `LEARNED.md` and
`.a2/summary.txt`. The agent ends its turn when the node accepts the
submission. Installation registers the
[a2 skill](skills/a2/SKILL.md) in the user-level discovery directories:

- Codex, Gemini CLI and Antigravity CLI: `~/.agents/skills/a2/SKILL.md`.
- Claude Code: `~/.claude/skills/a2/SKILL.md`.
- Antigravity global configuration: `~/.gemini/config/skills/a2/SKILL.md`.

Custom `CODEX_HOME` and `CLAUDE_CONFIG_DIR` paths and existing legacy A2
skill installations are refreshed too. The standalone
`~/.local/share/agent-angel/SKILL.md` copy remains available.
New agent sessions discover the skill by its name and description. Run
`a2 --skill` to print the bundled skill directly from the installed binary.

### Fix `a2: command not found` in Bash

Run `"$HOME/.local/bin/a2" --help`. If it works, restore your Bash path below.
If the file is missing, [install the node](#install-a-node-from-an-existing-checkout).

```bash
export PATH="$HOME/.local/bin:$PATH"
grep -qxF 'export PATH="$HOME/.local/bin:$PATH"' ~/.bashrc 2>/dev/null ||
  printf '\n%s\n' 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
command -v a2
a2 --help
```

## Dashboard

Open `/` on the Hub's API port. The default HomeStack address is
`http://angel.homestack.app:8080/`. Laravel Rust 0.4.0 starts the application
and handles `/healthz`. Axum serves the dashboard, API and WebSocket.
The binary includes The Mechanics 0.1.12 and IBM Plex fonts.

The dashboard refreshes nodes, sessions, runs and wakes every five seconds.
The read-only **Dashboard** overview uses the latest 1,000 runs for its
counters and 24-hour chart. If a refresh fails, the dashboard keeps the last
successful result and marks it as stale.

- **Nodes** shows the approval status and the time of the last contact under
  **Last seen**. Check a `PENDING` node's ID before approving it.
  `APPROVED` describes permission to run workloads. Check **Last seen** for activity.
- **Sessions** shows the timeline of the selected session. Choose a step to
  move the timeline to the left and open **Details** on the right.
- **Runs** and **Wakes** show details for the selected card. Follow a session
  link to open its timeline at the corresponding step. The back button restores
  the original selection, search filter and scroll position. In **Wakes → Details**,
  **Dismiss wake** closes an unacknowledged wake after confirmation. Queued wakes
  also offer **Set account** in Wakes and run Details. **Force wake** bypasses
  the quota check for one delivery attempt after a usage limit warning. The compact run
  Details panel groups tags, alerts, memo, execution metadata and identifiers.

## Sessions and steps

```sh
a2 submit --session f3-search --name baseline --session-dir trial --memo memo.md --profile cpu-strict --no-wake -- ./runner
a2 session list
a2 session show f3-search
a2 status baseline
a2 history --session f3-search
# Close the session when the entire study is complete.
a2 session close f3-search
```

Session names are unique and case-sensitive. Use 1–80 ASCII letters, digits,
hyphens or underscores. The first step creates the session on a node. Later
steps can use different directories on that same node. Only one step can run
at a time in a session. Wait for all running and queued steps to finish before
closing the session. A closed session cannot accept new runs.

Submitting with `--session` requires a reachable Hub. If you omit it, the node
uses `.a2/session_id` to associate the directory with a session. If you omit
`--name`, the Hub assigns a step number such as `#2`.

Commands accept a name or a unique UUID prefix. Use a longer prefix if several
IDs match. Quote names beginning with `#` in the shell. The CLI displays times
in UTC. Use `--json` for full IDs and Unix timestamps.

### Queue independent runs

Use the same `--queue` from the first submission onward to serialize trials
on one node, even across sessions. Each command submits and schedules one
run. On an open queue the first starts immediately. Later runs wait in
acceptance order by default.
Prepare a separate directory, runner and memo for every outstanding step.

```sh
a2 submit --queue gpu0 --session test-a --name baseline --session-dir trial-a --memo memo.md --profile gpu-session --no-wake -- ./runner
a2 submit --queue gpu0 --session test-b --name variant --session-dir trial-b --memo memo.md --profile gpu-session --no-wake -- ./runner
a2 status --all
a2 session list
```

Queue names follow the session naming rules and require a reachable Hub at
submission. They do not select hardware. Different queues and unqueued runs
can overlap. Within one session, all outstanding steps must use the same
queue. A paused run holds its slot. Success, failure or a stop releases it.
For steps that depend on the result, decide what to submit after the wake.
The node restores waiting jobs on restart. Keep inputs unchanged until done.

The Sessions view shows the running or paused step first, then the earliest
submitted waiting step (`QUEUED`), otherwise the last outcome. Use `a2 q`
for the current dispatch order. A successful open session
shows `IDLE`. A closed session shows `CLOSED`. The API returns this as
`activity` and keeps `status` for the open/closed lifecycle.

Use `a2 stop RUN_ID --reason "Duplicate trial"` to cancel a waiting step or
request a cooperative stop. A stop affects just that step. To cancel a batch,
cancel waiting steps first. Check `a2 commands` and `a2 status RUN_ID` for
confirmation. Stop reasons are visible on the Hub. Never include secrets.

Upgrade the Hub, CLI and node together. Run `make install` on each node
and check the [upgrade status](#upgrade-a-busy-node) if it was busy.

### Manage work queues from the terminal

`a2 queue` and `a2 q` read the local daemon by default. Use `--node` with a
hostname or UUID prefix to reach one node through the Hub. Use `--all` for
all approved nodes. Each unavailable node has a separate error. The view
includes test jobs, running and paused jobs in named queues, waiting jobs
and empty queues on hold. Use `a2 status --all` for work outside queues.

```sh
a2 q                       # Local queues in dispatch order
a2 q gpu0 --watch          # Refresh one local queue every two seconds
a2 q --node gpu            # One node through the Hub
a2 q --all -i              # Interactive view across nodes
a2 --json q --all          # One snapshot, or add --watch for JSON lines
```

Position 1 is the next waiting job. The current job occupies its own slot
until it finishes, including while paused. Use a full run UUID, a unique
prefix or an exact run name. These examples show individual operations.

```sh
a2 q top RUN_ID
a2 q bottom RUN_ID
a2 q move RUN_ID 2
a2 q cancel RUN_ID --reason "Duplicate trial"
a2 q hold gpu0
a2 q resume gpu0
a2 q --node gpu clear gpu0
```

`hold` prevents new starts, even on an empty queue. Running jobs continue.
`resume` releases that hold. Both the hold and the waiting order survive
restarts and upgrades. During a scheduled upgrade, `Update pending`
(`update_pending` in JSON) marks a temporary block on all queue starts
on that node. This block ends automatically.

`cancel` and `clear` affect only waiting jobs. Clearing requires confirmation
or `--yes`. The node rejects a move or clear if the waiting list changed
since it was read. Check the queue again after a timeout or partial failure.
Direct commands target one node at a time. In the interactive view, commands
always target the selected row's node.

| Key in `a2 q -i` | Action |
| --- | --- |
| ↑ / ↓, click or scroll | Select a row or scroll the preview |
| Shift+↑ / Shift+↓ | Move the selected waiting job one position |
| Enter / M | Show details / preview the current memo |
| L | Cycle through live stdout, stderr and the list |
| Tab / Esc | Cycle panels / return to the list |
| P | Hold or resume this queue |
| D / Shift+C | Confirm cancellation of this job / all waiting jobs in this queue |
| Q | Quit |

Local previews use the daemon socket. Remote memo access follows
[`memo_roots`](#commands-and-memos). Remote log access is disabled by default.
To share the last 64 KiB of each active job's current log files with **every
Hub client**, set `share_queue_logs = true` above the profile sections of
`~/.config/agent-angel/node.toml` on the compute node. Restart `angeld` when
idle. Only enable this on a trusted network. Logs can contain secrets.

### Commands and memos

Write a one-sentence objective of up to 256 characters on the first line of
`memo.md`. The daemon skips blank lines, removes a leading `# ` and truncates
the title to 256 characters. The Hub stores the title, path and SHA-256 digest.
The file stays on the node.

**Command** in **Details** shows the program and arguments for the selected
step. For a resumed run, it shows `resume_cmd` when supplied. **Copy** quotes
the arguments for a POSIX shell. The command excludes environment variables
and sandbox settings. Hub API clients can read the arguments, so keep secrets
out of them.

**Preview memo** and **Download memo** fetch the current file from the approved
node over WebSocket. If the SHA-256 digest has changed since submission, the
dashboard warns you before downloading. The Hub processes the file in memory
and keeps its contents out of SQLite and the event queue.

**Memo access is disabled by default.** Any client with access to the Hub API
can download shared memos. Enable this feature only on a trusted network.
After updating the Hub and node, add the absolute paths of permitted projects
or workspaces to `~/.config/agent-angel/node.toml`, above the profile sections.
Restart `angeld` when the node is idle.

```toml
memo_roots = ["/work/projects"]
```

The node looks up the file path in its local run record. The session directory
must be one of the allowed roots or a directory beneath it. The memo must be
inside the session directory. This feature requires Linux with `openat2` and
`/proc/self/fd`. The node reads regular UTF-8 files up to 1 MiB. It rejects
symbolic links, files with multiple hard links and paths that cross additional
mount points inside the allowed root.

### Upgrading existing sessions

Back up SQLite before upgrading. Update the Hub first, then update `angeld`
and the CLI together while the node is idle.

Migration preserves existing IDs and numbers steps in creation order. It
normalizes legacy session names and adds suffixes such as `-2` and `-3` to
resolve duplicates. The database cannot recover missing titles or digests.

### Telemetry

The runner receives the session name in `A2_SESSION` and the run ID in
`A2_RUN_ID`. A telemetry producer can use the session name as `session.id`
in Visualis. The producer assigns its own `experiment_id` according to
the telemetry protocol. The services can operate independently without sharing
a database, libraries or API calls. See the node telemetry section below for
correlating an experiment with a run and receiving rejection alerts.

Set `A2_DASHBOARD_URL` on the Hub to a template such as
`https://charts.example/s/{session}` to add an external link to the timeline.
The destination must support the chosen URL format. The browser opens the
link directly. The Hub does not fetch charts.

## Tags and test runs

Use repeatable `--tag NAME` options when submitting. `--test` is an alias for
`--tag test`. Tags are trimmed, lowercased and limited to 1–32 ASCII letters,
digits, hyphens and underscores.

```sh
mkdir -p ~/angel-test
printf '%s\n' 'Dashboard test' > ~/angel-test/memo.md
a2 submit --test --tag smoke --tag gpu --session-dir ~/angel-test --memo memo.md --profile cpu-strict --no-wake -- /usr/bin/sleep 120
a2 tag add baseline verified
a2 tag rm baseline verified
a2 tag add f3-search test --session
a2 tag rm f3-search test --session
```

Identifiers accept names and unambiguous UUID prefixes. Use `--session` for
a session when a run has the same name, or specify the target's UUID.
Use `+ Tag` and the removal buttons on tag chips in Dashboard Details or the
session header. Search by tag name or use `tag:NAME` for an exact match.

The special tag `test` controls visibility. A run counts as a test if either
it or its session has that tag. New runs in a session tagged `test` also
receive the tag directly. Removing the session tag exposes runs without
their own `test` tag. The Dashboard hides test runs by default. In
**Settings**, select **Show test runs** to include them in statistics, lists,
timelines and charts. Sessions disappear when all their steps are hidden.
The browser remembers this preference and the **Time zone** setting.

Tags apply to all viewers. Changing them does not cancel runs or wakes.
SQLite upgrades preserve old individual test flags and session overrides as
`test` tags. JSON responses include the directly assigned `tags` array and
the effective `is_test` boolean. Session lists retain the former aggregate
`is_test` indicator when all steps are tests. The CLI and API include tests
by default. On runs, sessions and wakes, `include_tests=false` filters before
the query limit. On run and session lists, `tag=NAME` selects matching tags
(the run filter `tag=test` also matches a tagged session).

## Deployment and limits

The [HomeStack manifest](.homestack/services/angel/) uses schema 3 and a
local 5G volume. Build the image with
`podman build -t localhost/angel-hub:dev .`. The server listens on port 8080
by default. Grant UID 10001 write access to `/data`. SQLite uses write-ahead
logging (WAL). Before upgrading, use SQLite's online backup facility or stop
the Hub before copying the database. The health check is `GET /healthz`.

### Publishing the image

[GitHub Actions](https://github.com/hipotures/agent-angel/actions/workflows/hub.yml)
builds a Linux amd64 image on code changes to `main` and on manual runs.
After checking `/healthz`, the workflow publishes the image to GHCR with the
tags `latest` and `<Cargo version>` (`MAJOR.MINOR.PATCH`). HomeStack selects
numeric versions.

On first publication, check the [package visibility](https://github.com/users/hipotures/packages/container/agent-angel-hub/settings).
HomeStack requires anonymous read access. Repository and package visibility
are independent. Making the package public is irreversible. Test anonymous
access on a machine without GHCR credentials.

```sh
podman pull ghcr.io/hipotures/agent-angel-hub:latest
```

### Configuration

- HomeStack sets `A2_QUOTA_URL` from **Account limits URL** (`quota_url`).
  The manifest default is `http://limits.homestack.app:8080/api/v1/profiles/{id}/limits`.
  Use the local address from the Hub. The external dashboard is at
  `https://limits.hs.armum.eu/`. For the Agent Accounts endpoint above, the Hub
  reads `GET /api/v1/profiles` on each quota check, including retries of pending
  wakes. It prefers a top-level profile `id`, then looks for a unique
  `account.provider_id` match, with a case-insensitive `account.email` fallback.
  Matches are restricted to the submitting agent provider when the profile
  declares its provider. A profile with no account identity can use the exact
  email as its display name. For ambiguous accounts, set `A2_ACCOUNT` to the
  desired profile ID before submitting. Other URL templates use the submitted
  identifier directly. Saved application settings take
  precedence on update. For an existing installation, correct any outdated
  URL in HomeStack and keep the literal `{id}` placeholder. The Hub reads
  `snapshot.limits` for the 300-minute and 10,080-minute windows. Set
  `A2_5H_POINTER` and `A2_WEEKLY_POINTER` to override the JSON Pointer paths
  for the remaining percentages. Each window must have at least 5% remaining.
  A missing source, an error or a stale snapshot keeps the wake in the queue.
  The Hub rechecks waiting quota within 60 seconds, honoring shorter provider
  retry hints. Wake delivery resumes when a fresh response confirms enough quota.
  See [Manage queued wakes](#manage-queued-wakes) for account corrections
  and HTTP error diagnostics.
- Set `A2_AUTO_APPROVE_CIDRS` to a comma-separated list of networks. The Hub
  checks the direct TCP peer address. Exclude proxies that handle enrollment
  for multiple untrusted clients.
- On each HomeStack VM, follow the [installation instructions](#installation).
  After an update, use `a2 doctor` to check user lingering
  and controller delegation. Each node needs initial approval. While offline,
  it retains the last decision for the configured Hub URL. Allow outbound
  HTTP and WebSocket connections.
- On an operator workstation, install the binary and set `A2_HUB_URL`. Use
  `a2 node list --pending`, `a2 node approve NAME`, `a2 status --all`,
  `a2 history --limit 20`, `a2 wakes` and `a2 commands`. Run control
  operations return a command ID. Check `a2 commands` for the result on the VM.
- Pause new wakes with `a2 drain --account ID`, `a2 drain --node NAME` or
  `a2 drain --global`. Use `a2 undrain ID` to remove one drain or `a2 undrain`
  to remove all drains.

### Manage queued wakes

Inspect the wake's state, account, `last_error` and `next_attempt_at` with
`a2 wakes` or `a2 --json wakes`. Use `a2 ack RUN_ID` on the agent's node
after delivery. For a wake still in the Hub queue, `a2 ack` may report
`no wake`. Operators can manage these records directly on the Hub:

```sh
a2 wake dismiss RUN_OR_WAKE_ID
a2 wake set-account RUN_OR_WAKE_ID ACCOUNT_ID
```

- **Dismiss** sets any unacknowledged wake (including `WAKING`) to `ACKED`
  and closes pending delivery commands. The run's execution state and
  acknowledgment timestamp are preserved. Use this when the notification
  is no longer needed. The dashboard offers the same action under
  **Wakes → Details → Dismiss wake** or the wake banner in run Details.
- **Set account** corrects an account in `WAITING_QUOTA`, `HELD` or
  `READY_TO_WAKE`. It updates the wake and the associated run's account
  in the Hub, clears `last_error` and makes the wake eligible for an
  immediate quota retry. Active drains are reevaluated for the new account.
  Use **Set account** in the Dashboard. Known profile display names appear
  in Details; the full account ID is available under Full identifiers.
  Fix `A2_ACCOUNT` for future submissions as well.

Both commands support `--json`, exact run names and full or unambiguous
UUID prefixes for runs and wakes. If a run has several unacknowledged
wakes, specify the wake ID. These operations are applied directly by the Hub.

For HTTP errors from the quota provider, `last_error` includes the resolved
request path, for example `404 Not Found (/api/v1/profiles/profile123/limits)`.
Use that path to check the configured URL and resolved profile ID.
With Agent Accounts, use the correct top-level profile ID as `ACCOUNT_ID`.

## Runner protocol

At each experiment boundary, check `.a2/stop` first, even while paused.
If present, write `.a2/checkpoint.json` atomically, remove `.a2/stop` and exit
with code 75. If `.a2/pause` exists, release the GPU, create `.a2/paused` and
check the markers every five seconds. Remove `.a2/paused` when the pause ends.

`a2 stop ID --reason "Runner unresponsive" --force -y` stops the systemd scope without guaranteeing a
checkpoint. Use `a2 continue ID --no-wake` to resume without a console.
To specify a separate resume command, pass
`--resume-cmd '["./runner","--resume"]'` at submission.

### Progress and resource limits

Uncomment `progress` in the profile if the runner updates the file named by
`A2_HEARTBEAT`. For `kind="unix_socket"`, set `host_path` to the absolute path
of the collector socket. The runner receives it as `A2_PROGRESS_SOCKET`.
The collector confirms progress by updating `.a2/heartbeat`. With networking
enabled, set `kind="http"` and `url` to track changes in the JSON `heartbeat`
field. The visualis-source `/health` endpoint reports telemetry availability only.

### Visualis telemetry

On a node with [Visualis](https://github.com/hipotures/visualis) installed,
a2 reads `VISUALIS_SPOOL` from
`~/.config/visualis/source.env`. Trusted CPU/GPU workloads receive
that absolute path in `VISUALIS_SPOOL` and a writable bind of the spool at the same
path inside bwrap. The installed visualis-source can collect measurements as soon
as the runner publishes them, including with networking disabled. The spool
is shared producer storage; the `eval-untrusted` profile has no access to it.
The service configuration and source token stay outside the sandbox. Without
a local Visualis installation, use a spool inside the session directory.
`a2 doctor --verify-sandbox` checks the configured mount when available.

The node checks the local visualis-source user journal every 30 seconds for retained
measurement files associated with the running experiment, since that run
started. The default experiment ID is the value of `A2_RUN_ID`. If the producer
uses a different experiment ID (including after a resume), it should atomically
write `.a2/visualis-experiment` (legacy `.a2/mv-experiment` is still accepted) in its session directory with a single line containing
`A2_RUN_ID`, a space, and the actual experiment ID before publishing telemetry.
The node ignores registrations for previous runs. It sends at most one
`TELEMETRY_REJECTED` warning per run, with the source diagnostic in the Hub event
and summary. Usual wake preferences apply. The warning never pauses or stops
computation. Source journal access is required; delivery delays without a
logged rejection are outside this check.

The node also checks resource telemetry every 30 seconds. If the systemd
scope information, cgroup CPU accounting, or required GPU NVML readings are
unavailable for five continuous minutes, it raises `TELEMETRY_UNAVAILABLE`.
For a run publishing Visualis telemetry (its run-scoped registration
or experiment spool directory identifies it), failure of the configured
`metrics_url` health endpoint raises the same advisory after five minutes.
With the default `http://127.0.0.1:8790/health` setting, the node reads
`VISUALIS_SOURCE_BIND` from the local Visualis configuration for each check.
Wildcard listeners are checked via the corresponding loopback address, and
specific listeners are checked at their configured address and port. Custom
`metrics_url` values override automatic discovery.
Each source emits one advisory per outage, rearmed by a healthy sample.
Outage records survive daemon restarts. Usual wake preferences apply and the
advisory does not request pause or stop. The local health endpoint checks the
source's availability; it does not confirm remote collection.


| Resource | Alert threshold | Stop threshold |
| --- | --- | --- |
| Free inodes | 15% | 2% |
| Free space on volumes larger than 20 GB | 20 GB | 2 GB |
| Free space on volumes up to 20 GB | 15% | 2% |

Use a separate session directory without secrets. The workload can access
everything inside it. The sandbox limits apply to the workload. The agent CLI
runs with the user's permissions. `MemoryMax` limits RAM. The node monitors VRAM.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
python3 crates/angel-hub/tests/queues.py
cargo test -p angel-cli --locked --test local -- --ignored
cargo build --workspace --release --locked
```

## API v1

[angel-core](crates/angel-core/src/protocol.rs) defines the message types.
Identifiers are UUIDs. Event timestamps use milliseconds since the Unix
epoch. Hub list responses use seconds.

The operator and nodes share a trusted LAN. Any client with API access can
perform administrative actions and claim another node's UUID. For external
access, use Pangolin and block direct access to the Hub port.

| Endpoint | Request | Response |
| --- | --- | --- |
| POST /api/v1/nodes/enroll | Enrollment | EnrollmentReply |
| POST /api/v1/events | Event | EventReceipt |
| GET /api/v1/ws | NodeFrame after WebSocket upgrade | HubFrame |
| GET /api/v1/queues | Optional `node` hostname or UUID prefix | Live queue snapshots with per-node errors when listing all nodes |
| POST /api/v1/queues/{id} | Full node UUID and JSON `action` of `list`, `hold`, `resume`, `move`, `cancel`, `clear` or `read` | Live node response, caching disabled |
| POST /api/v1/queued-submissions | Submitted event with queue name | Session ID, session name and step name |
| POST /api/v1/runs/{id}/stop | Required reason (1–512 printable characters), optional force | Stop command |
| POST /api/v1/submissions | Event with Submitted payload | Session ID, session name and step name |
| GET /api/v1/sessions | Optional `include_tests`, `tag` | Session list |
| GET /api/v1/sessions/{name} | Name or ID | Session, steps, alerts and wakes |
| GET /api/v1/runs | Optional `include_tests`, `tag`, `node`, `session`, `limit` | Run list |
| POST /api/v1/runs/{id}/tags | `{"tag":"verified"}` | ID, tags and effective is_test |
| DELETE /api/v1/runs/{id}/tags/{tag} | | ID, tags and effective is_test |
| POST /api/v1/sessions/{id}/tags | `{"tag":"test"}` | ID, tags and session test state |
| DELETE /api/v1/sessions/{id}/tags/{tag} | | ID, tags and session test state |
| POST /api/v1/sessions/{id}/test | Boolean `is_test` in a JSON object | Legacy alias for changing the session test tag |
| POST /api/v1/runs/{id}/test | Boolean `is_test` in a JSON object | Legacy alias for changing the run test tag |
| POST /api/v1/sessions/{name}/close | `{}` | Closed session |
| GET /api/v1/memos/{id} | Full run UUID | Current memo (`text`, `html`, `changed`), caching disabled |
| GET /api/v1/runs/{id} | Name or ID | RunStatus, memo metadata and `command` argument array |
| GET /api/v1/wakes | Optional `include_tests` | Wake list with state, account, error and retry time |
| POST /api/v1/wakes/{id}/dismiss | `{}` | `wake_id`, `run_id`, `state` (`ACKED`) |
| POST /api/v1/wakes/{id}/account | `{"account_id":"profile123"}` | `wake_id`, `run_id`, `account_id`, `state` |

Queue requests require a live approved node with `queue-control-v1`.
Send `queue` for hold, resume and clear, and `run_id` for move, cancel and
read. Move takes a one-based `position`. Move and clear also take `expected`,
the ordered UUIDs of all waiting jobs in that queue. Cancel and clear take
a printable `reason` of 1–512 characters. Read takes a `stream` of `memo`,
`stdout` or `stderr`. The Hub never schedules these requests for later delivery.

The node stores its UUID in `~/.local/state/agent-angel/node_id`. On connection
it sends `HELLO` and receives `STATUS`. Only approved nodes receive commands.
The Hub sends `RECEIVED` after persisting a WebSocket event. Retries reuse the
event or command ID. The receiver must detect duplicates before changing state.
An agent acknowledgment applies to a specific wake. Herdr wake delivery and
console resets use its native `agent prompt` submission with ordered text and
Enter. The tmux driver waits briefly between inserting text and Enter for Codex.

## Node behavior

- The agent and workload run on the same VM. Operators can control them remotely.
- Before a reset or wake, the driver verifies process identity and checks
  whether the turn has ended. Typing, an active turn or a blocked state delays
  delivery. Herdr delivery also requires a recognized empty input area and
  a stable screen, including when a draft has been idle for several seconds.
  If the input area cannot be recognized, delivery waits. The tmux fallback
  requires five seconds of quiet when typing or turn detection is unavailable.
  After 120 seconds, the driver skips the reset and reports the reason.
  An unsuccessful wake returns to the queue.
- If a configured heartbeat stops for 120 seconds, the node raises an alert
  and requests a pause. The `.a2/paused` marker confirms that the runner has
  paused. With network isolation, progress comes from a file in the session
  directory or an explicitly mounted Unix socket.
- Resuming creates a new run with the original argument list and profile.
  An optional `resume_cmd` supplies a separate argument list. The runner
  receives `A2_CONTINUE=1` and `A2_CHECKPOINT`. The `--no-wake` flag disables
  resets and wakes while keeping reporting active.
- The daemon reads stdout and stderr concurrently. Each stream has a current
  file and one previous generation, each 16 MiB by default. Each run has its
  own log directory outside the workload's reach.

### Application brand assets

The logos and favicons are generated by [The Mechanics](https://github.com/hipotures/the-mechanics). `brand.lock` pins the release and archive checksum. Run `scripts/sync-brand.sh` after updating the lock; CI verifies the committed assets with `scripts/sync-brand.sh --check` before building.
