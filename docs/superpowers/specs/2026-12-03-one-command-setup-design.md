# One command to run paper, one to run live

Date: 2026-12-03. Status: design, awaiting owner review. No code is written yet.

Owner's request: "Add a CLI: one command to run paper trading and one for live. Make it easier
for new users or users who are not techie enough to set this up."

The live-trading invariants in `CLAUDE.md` are binding. This design adds no new way to send a
live order and removes no gate. Alpaca live has never been exercised against the real service,
and neither has anything described here.

## 1. Decisions in short

| # | Decision |
|---|---|
| D1 | The entry point is one POSIX shell script at the repo root: `./ennead`. The user needs Docker Desktop and the code (git clone or the GitHub ZIP). No Rust, Python, curl or openssl on the host. |
| D2 | `deskctl` always runs inside the locally built `desk:local` image. No prebuilt binary and no published image: the release workflow publishes neither today, and adding that is a separate job (open question Q1). |
| D3 | Two small additions to `deskctl` so that it works inside the API container: an in-container session, and `connection save-paper-setup`. Nothing else in Rust changes. |
| D4 | `deploy/.env` and the files under `deploy/secrets` are the only install state. Every subcommand derives the same overlay list from them. There is no extra state file. |
| D5 | `./ennead paper` is idempotent. It never deletes data. Deleting the database is a separate command, `./ennead reset`, behind a typed phrase, and it is refused on an install with live set up. |
| D6 | `./ennead live` saves the live key files, runs the read-only live check and starts the live overlay. It never unlocks, never does any of the five in-app steps, never touches limits, authority, mandates, approvals or the live symbol list. |
| D7 | The operator flag `DESK_LIVE_TRADING=enabled` is written only after the person types `ENABLE LIVE ORDERS` at a terminal. Without it the live worker runs exits-only. No flag, variable or piped input replaces the typing. |
| D8 | The live "Broker" step stays in the app. The brief allowed the command to "set up the Alpaca live connection", but saving the live broker is step 1 of the five steps the command must never skip, and the contract says only `putLiveAccessBroker` writes it (open question Q2). |
| D9 | Windows: WSL2 with Docker Desktop's WSL integration, run from the WSL shell. No `.ps1`, and Git Bash is not supported. |
| D10 | Tests use a stub `docker` on `PATH` plus shellcheck. There is no dry-run mode: the stub exercises the real script, and a dry-run switch would be a second code path to keep honest. |

## 2. Why a shell script

| Option | Verdict |
|---|---|
| Root shell script, `deskctl` in the image | **Chosen.** Needs only Docker. The image already has `deskctl` as its entrypoint. |
| `deskctl up` subcommand | Rejected: something must run `deskctl` on the host, which means Rust or a downloaded binary. |
| Prebuilt binary or pulled images | Rejected for now: `release.yml` only creates a GitHub Release, `release.lock` pins base images only, and `init` falls back to `desk:local`. Worth doing later, because it would remove the long first build (Q1). |
| `.ps1` for Windows | Rejected: a second script to keep in step, and the compose files assume POSIX paths and file modes. |

The script is plain `sh` (no bashisms), so it runs with macOS `/bin/sh`, dash and WSL. Hidden
input uses `stty -echo`, with a trap that restores the terminal on exit or Ctrl-C.

## 3. Commands

```
./ennead paper            set up and start paper trading (safe to rerun)
./ennead live             add the Alpaca live worker (real money, gated)
./ennead live off         turn the operator flag off (live worker goes exits-only)
./ennead status           is it running, is it healthy, what is it doing
./ennead logs [service]   follow the logs (default: api and the workers)
./ennead open             make a new sign-in link and open it
./ennead stop             stop the desk; data is kept
./ennead reset            delete the database (typed phrase; refused when live is set up)
./ennead ctl <args...>    run deskctl inside the API container (doctor, breaks, live revoke ...)
./ennead help
```

`paper --new-key` and `live --new-key` ask for the key again and replace the files. Those are
the only options.

### 3.1 One overlay list (D4)

One function builds the compose arguments, and every subcommand uses it:

| Condition | Arguments added |
|---|---|
| always | `-f deploy/compose.yaml -f deploy/compose.build.yaml` |
| `deploy/secrets/alpaca_key_id` exists and is not empty | `-f deploy/compose.paper-broker.yaml` |
| `deploy/.env` names `ALPACA_LIVE_KEY_ID_FILE` | `-f deploy/compose.live.yaml --profile live` |

This matters for safety. If `paper` or `stop` used a shorter list than the running stack, a
rerun would recreate the API without its live key files and leave the live worker as an orphan
that no command addresses.

Every start is `up -d --build`. That is the fix for stale images: an unchanged checkout is a
cache hit and takes seconds.

### 3.2 Only `deploy/.env` configures the stack

Compose also reads variables from the caller's shell, and `compose.live.yaml` says the flag may
come from "deploy/.env or the shell". So an exported `DESK_LIVE_TRADING=enabled` would turn the
flag on with nothing typed. The script therefore unsets, before its first `docker` call, every
variable the compose files interpolate: `DESK_LIVE_TRADING`, `DESK_WORKSPACE`, `DESK_DISCOVERY`,
`DESK_MARKET_SCAN`, `DESK_MARKET_SCAN_LIVE`, `DESK_MARKET_DATA`, `DESK_MARKET_DATA_LIVE`,
`DESK_MARKET_POLL_SECS`, `DESK_MARKET_FEED`, `DESK_ALPACA_SYMBOL_MAP`,
`DESK_ALPACA_LIVE_SYMBOL_MAP`, the image names and every `ALPACA_*_FILE` name. `deploy/.env` is
then the single source, which is what D4 and D7 rely on. `scripts/dev-up.sh` already unsets the
flag for the same reason.

### 3.3 Edits to `deploy/.env`

One function, `env_set KEY VALUE`: it rewrites the file through a temporary file in the same
directory (mode 0600), replaces every existing line for that key and adds one if there is none.
Nothing is appended blindly, so reruns never stack duplicate lines. Only file names and switches
go in `.env`. A key or secret value is never written there.

## 4. `./ennead paper`, step by step

Each step prints one short line. Each failure prints what happened and the one fix (section 7),
then stops with a non-zero exit. Nothing falls back silently.

1. **Checks.**
   - `docker` exists, `docker info` answers, `docker compose version` is 2.20 or newer.
   - No other copy of the desk is running. The compose project name is fixed (`research-desk`),
     so two checkouts share containers and volumes. If the running project's working directory
     label is not this checkout's `deploy/`, stop and name the other path.
   - Port 8080: free, or held by this stack's own `api` container. Anything else is an error
     that names the holder (the container name from `docker ps`, or the PID from `lsof` when it
     is available). The script never kills anything.
   - On an install with live set up, a rerun may recreate the live worker (for example after a
     code change). The script says so, "The live worker restarts. For a few seconds an open
     live position relies only on the stop order resting at Alpaca. Type RESTART to continue.",
     and needs a terminal. `live` reruns ask the same.
   - Free disk under 10 GB: a warning, not a stop. "No space left on device" during the build
     is mapped to its own message.
2. **Build the desk image.** `docker build -f Dockerfile.desk -t desk:local .`, with the note
   "the first build takes several minutes". This comes before `init` because `compose.yaml`
   refuses to parse without `DESK_IMAGE` and `PG_IMAGE`, which `init` writes.
3. **Install: first run or existing.**
   - Neither `deploy/.env` nor `deploy/secrets` exists: run the existing `init` in a one-off
     container, as the host user so that the files belong to that user:
     `docker run --rm --user "$(id -u):$(id -g)" -v "$PWD/deploy:/deploy" desk:local --deploy-dir /deploy init`.
     Its output (which holds the sign-in link) is discarded; step 9 makes the link. On macOS the
     script then sets the secret files to 0600, which is what `init` does natively there.
   - Both exist: say "existing install found, keeping it" and go on. `init` is not called, so
     its "refusing to overwrite" error can no longer appear.
   - Only one exists, or `.env` lacks an image line: stop. The script never deletes or
     regenerates either one, because the database volume only opens with the matching passwords.
4. **Alpaca paper key.** If `deploy/secrets/alpaca_key_id` and `alpaca_secret` exist and are
   not empty, they are kept. Otherwise:
   - Standard input must be a terminal. If not, stop and say so. There is no way to pass a key
     by argument or environment variable, so it cannot land in shell history or a CI log.
   - Ask for the key id and the secret, both with echo off. Reject empty values and values
     with white space. Print "saved" and nothing else: no value, no length, no suffix.
   - Write the files with the same modes as `init` (0600 on macOS, 0644 on Linux inside the
     0700 directory, because the container user is uid 10001).
   - `env_set ALPACA_DATA_PAPER_KEY_ID_FILE ./secrets/alpaca_key_id` and the matching
     `..._SECRET_FILE`. The overlay's defaults already give a real workspace, the daily scan
     and the paper market data.
5. **Start.** `docker compose <overlays> up -d --build`. No `--wait`: the paper worker restarts
   on purpose until step 7. If `up` fails, the script reads the `migrate` log and maps the
   known causes (section 7).
6. **Wait for health.** Poll `exec -T api deskctl health --local` for up to 5 minutes, with a
   dot per try. Then read the `migrate` log once: if it says the database "stays demo", stop
   with that message (section 7). A demo database is never treated as a working paper setup.
7. **Point the desk at Alpaca paper.**
   - If `doctor` already reports the gateway `alpaca_paper`, skip this step.
   - `ctl connection save-paper-setup` (new, section 6). It is idempotent. This removes the
     409 "Save the Alpaca paper setup before switching to it".
   - `ctl connection switch --to alpaca --reason "paper trading set up by ennead paper"`, up
     to 6 tries, 10 s apart, because the worker must have read the paper account in the last
     two minutes. `changed: false` is success. After the last try, show the last 20 lines of
     the worker log and the key message from section 7.
8. **Check.** Wait up to 2 minutes for `doctor` to show `gateway ... alpaca_paper`, then print
   the `doctor` report. A row that is not `ok` is shown as it is. A closed market is named as
   the normal reason for a `market feed` row that is not ok.
9. **Sign-in link.** Same as `./ennead open`: write 32 random bytes as hex from `/dev/urandom`
   to `deploy/secrets/setup_token`, register it with the existing
   `run --rm --no-deps migrate register-setup-token /run/secrets/setup_token`, and print the
   link. A fresh link every run is the fix for "the link only works once". `open` also starts
   the browser (`open` on macOS, `xdg-open` on Linux; WSL prints the link only). `paper` prints
   it and does not start a browser.
10. **What happens next**, in plain English:

    ```
    Your desk is running on your Alpaca PAPER account: real prices, fake money.
    Nothing here can send a real-money order.

    Open this link to sign in (it works once, for 24 hours):
      http://127.0.0.1:8080/setup?token=...

    What happens now:
    - Before the US market opens each trading day (about 09:00 New York time) the crew scans
      the market. The status card on the Desk shows what it found.
    - When a stock qualifies, the crew proposes a trade and waits for you to approve it.
      Nothing is sent without your approval.
    - "No trade today" is the normal answer. Days without a trade are expected.

    ./ennead status   check it      ./ennead logs   watch it
    ./ennead open     new sign-in link      ./ennead stop   stop it (your data is kept)
    ```

    The implementer takes the scan time from the worker's configuration and does not hardcode
    09:00 if the code says otherwise.

### 4.1 Companions

- **`status`**: the container list, the `doctor` report, and one line saying which mode the
  install is in: "paper", "paper + live worker (exits-only)" or "paper + live worker (live
  orders allowed by the operator flag)". The line is read from `doctor`, not from `.env`, so it
  states what is running.
- **`logs [service]`**: `logs -f --tail 100`.
- **`open`**: step 9 plus the browser.
- **`stop`**: `docker compose <overlays> down`, never `-v`.
  On an install with live set up this is the hard stop of the live worker, so it first prints:
  "This also stops the live worker. An open live position then relies only on the stop order
  resting at Alpaca. Type STOP to continue." It needs a terminal. Without one it refuses and
  prints the direct `docker compose ... stop account-worker-live` command from the runbook, so
  the kill procedure in `docs/runbooks/live.md` is never blocked by this script.
- **`reset`**: the only command that runs `down -v`. It explains that every run and trade
  record is deleted, that Alpaca keeps its own history, and that `deploy/secrets` is kept. It
  requires typing `DELETE MY DESK DATA` at a terminal. It takes no backup itself, because
  `deskctl backup` drives Docker from the host and cannot run in a container (Q3).
  The project name is fixed, so the volumes are shared by every checkout on the machine, and
  `reset` must not delete another install's data. It is refused when any of these holds, and
  the message points to backup and restore in the runbook:
  - this checkout's `.env` names the live key file (the database holds the real-money ledger);
  - the project has an `account-worker-live` container, running or stopped;
  - the project's containers were created from another directory.

  One case is left: another checkout that was fully stopped (`down`) leaves no container, only
  the volume. `reset` cannot tell whose volume that is, so its prompt says "This deletes the
  desk database on this computer, including one made from another copy of this project."
- **`ctl`**: `docker compose <overlays> exec -T api deskctl "$@"`. This replaces
  `cargo run -p deskctl --locked --` in the user docs for everything except `backup` and
  `restore`, which drive Docker from the host and still need `deskctl` built there (Q3).

## 5. `./ennead live`

### 5.1 What it may and may not do

| It does | It never does |
|---|---|
| Ask for the Alpaca live key id and secret (hidden) and write the two files | Unlock live, type or send GO LIVE, or call any live-access endpoint |
| Refuse when the live key id equals the paper key id | Save the live broker step, limits or authority (steps 1 to 4 stay in the app) |
| Write five file-name lines to `deploy/.env` | Approve a strategy version or a calibration, create or edit a mandate |
| Run the read-only `live-check` | Set or change the live symbol list, pins, excludes or scan settings |
| Start the live overlay and the live worker | Write `DESK_LIVE_TRADING=enabled` without the typed phrase |
| Write the operator flag after the typed phrase | Start a run or send an order |

The four gates stay where they are (DB CHECK, T1 `LIVE_DISABLED`, API 403, worker allowlist).
The script reaches none of them. With the flag on and nothing else done, every live request is
still refused.

### 5.2 Steps

1. **A terminal is required.** Without one, stop. `live` has no unattended mode.
2. **Banner**, always shown:

   ```
   REAL MONEY. This sets up the worker that can send real orders to your Alpaca LIVE account.
   Alpaca live has never been exercised against the real service by this project.
   Treat the first sessions as tests: the smallest limits, one position, and you watching.
   This command does not unlock live trading. Only you can, in the app, by completing the
   five Live access steps and typing GO LIVE.
   ```

3. **Paper must work first.** The API is healthy and the `doctor` report shows the gateway
   `alpaca_paper`. The script reads that row and not `doctor`'s exit code: `doctor` fails on
   any row, and the `market feed` row is not ok while the market is closed, which would refuse
   `live` on evenings and weekends. Otherwise: "Run ./ennead paper first."
4. **Live key.** As in paper step 4, to `deploy/secrets/alpaca_live_key_id` and
   `alpaca_live_secret`. Compare the live key id file with the paper one and refuse if they
   are equal (the worker checks again at start; this only gives the message earlier).
5. **Live check, before the stack changes.** A one-off container on the default network, with
   the two files mounted read-only one by one (the 0700 directory itself cannot be traversed
   by uid 10001 on Linux):
   `docker run --rm -v .../alpaca_live_key_id:/run/k:ro -v .../alpaca_live_secret:/run/s:ro desk:local live-check --key-id-file /run/k --secret-file /run/s`.
   It only sends GET requests and prints no key. If it fails, stop: nothing was started and
   `.env` is unchanged.
6. **File names in `.env`** (`env_set`): `ALPACA_PAPER_KEY_ID_FILE`, `ALPACA_LIVE_KEY_ID_FILE`,
   `ALPACA_LIVE_SECRET_FILE`, `ALPACA_DATA_LIVE_KEY_ID_FILE`, `ALPACA_DATA_LIVE_SECRET_FILE`.
   From here the overlay list includes the live overlay.
7. **The operator flag.** If `.env` already has `DESK_LIVE_TRADING=enabled`, say "Live orders
   are already allowed by the operator flag. Turn it off with ./ennead live off." and ask
   nothing. Otherwise show exactly:

   ```
   The operator flag is OFF. The live worker will run exits-only: it can route stops, targets,
   time stops and a flatten for a live position that already exists, and never a new entry.

   Turning the flag on lets the desk send REAL-MONEY orders to Alpaca live once you have also
   completed the five Live access steps in the app and typed GO LIVE there.
   This has never been exercised against the real Alpaca service.

   To turn it on, type exactly:  ENABLE LIVE ORDERS
   To leave it off, press Enter.
   >
   ```

   Only the exact line `ENABLE LIVE ORDERS` (case-sensitive) writes
   `env_set DESK_LIVE_TRADING enabled`. Anything else, including a typo, leaves the flag off
   and says so. The script reads this answer from the terminal only.
8. **Start.** `up -d --build` with the full overlay list. Wait for API health, then show
   `doctor` and `worker-health`.
9. **What to do next**, printed: sign in, go to Administration, Live access, and do the five
   steps yourself (broker, paper proof, limits, authority, GO LIVE), starting with the smallest
   limits and "Review every proposal". Then the three ways to stop, in order of force:
   `./ennead ctl live revoke --reason "..."` (entries stop), `./ennead live off` (flag off),
   `./ennead stop` (hard stop; a position then relies on its resting stop). It also says that
   live needs a closed paper trade, and 10 for a calibration approval, so today may be too
   early to unlock.

### 5.3 The flag, stated precisely

- **Stored** in `deploy/.env`, as today. It persists across `stop` and restarts until
  `./ennead live off`. The phrase is needed for the change from off to on, not for every start
  (Q4 offers the stricter rule).
- **Who writes it:** only step 7 of `live`. `paper`, `status`, `logs`, `open`, `stop`, `reset`
  and `ctl` never write or remove it. A `paper` rerun on a live install restarts with the flag
  as the operator left it.
- **`./ennead live off`** removes the line and recreates the API and the live worker. It asks
  for nothing, because it only reduces what the desk may do. The worker then runs exits-only.
  The flag is not a full kill switch: the hard stop is `./ennead stop`.
- **No bypass.** No option, environment variable or piped input supplies the phrase, and a
  `DESK_LIVE_TRADING` exported in the shell is unset before Docker is called (section 3.2).
- **What this is not.** It guards against an honest mistake and against a script calling
  `./ennead live`. It is not a security boundary: anyone who can edit `deploy/.env` could
  always set the flag, as today. The real boundary is unchanged: the unlock in the app.

## 6. Changes to `deskctl` (D3)

1. **In-container session.** `Api::connect` gets its token from `DESK_API_TOKEN`, or by
   running `docker compose exec api deskctl session-token` on the host. Inside the API
   container there is no Docker. Add a third source: when `DESK_API_TOKEN` is unset and the
   API role's secret file is present, mint the session in process with the code
   `session-token` already uses, and log it out on close as today. The token then never leaves
   the container, and `./ennead ctl doctor` simply works. Host behaviour is unchanged.
2. **`deskctl connection save-paper-setup`.** Finds the Alpaca paper connection and sends the
   same `PUT /v1/connections/{id}` the docs send with curl today (environment Paper, alias
   "Paper account", ref `vault:broker/alpaca`, endpoint `https://paper-api.alpaca.markets`).
   Idempotent. The server already answers 403 for a live connection on this route, and the
   command only ever selects the paper one.

No contract, migration, API or worker change. `init` is unchanged.

## 7. Errors: the message and the one fix

| What happened | How it is detected | Message and fix |
|---|---|---|
| Docker is not installed | `docker` not found | "Docker is not installed. Install Docker Desktop from docker.com, start it, then run this again." |
| Docker Desktop is not running | `docker info` fails | "Docker is installed but not running. Start Docker Desktop, wait until it says it is running, then run this again." |
| Compose is too old | version below 2.20 | "Update Docker Desktop, then run this again." |
| Rust is not installed | cannot happen | Nothing on the host needs Rust. |
| Stale image | cannot happen | Every start builds (`--build`). |
| Port 8080 is taken | step 1, or compose says "port is already allocated" / "address already in use" | "Port 8080 is in use by <name or PID>. Stop that program, then run this again." For a leftover dev server it names `scripts/dev-up.sh` as the likely source. Nothing is killed. |
| Another copy of the desk is running | project label points at another directory | "Another copy of the desk is running from <path>. Run ./ennead stop there first." |
| `migration N was previously applied but has been modified` | `migrate` log | "This database was made by an older version and cannot be upgraded. Your options: go back to that version, or delete the desk data with ./ennead reset and run ./ennead paper again." No automatic reset. On a live install the message points to the runbook instead. |
| Passwords do not match the database volume | `migrate` log: password authentication failed | "The database on this computer belongs to another install (another copy of this project, or an older deploy/secrets folder). Use that copy, or put back its deploy/secrets folder." `reset` is not offered here: it could delete someone else's records. |
| Half an install (`.env` or `secrets` missing) | step 3 | Names the missing one. "Restore it from your copy. If there is no desk data to keep, remove the other one and run this again." |
| `init` refuses an existing install | cannot happen | `init` runs only on a first install. |
| The sign-in link was used already | not an error | "Run ./ennead open for a new link." It is printed with every link. |
| 409, the Alpaca setup was not saved | cannot happen | `paper` saves it before every switch. |
| The switch keeps failing | six tries used | The worker log tail, then "If you see 401 or 'forbidden', Alpaca refused the key: run ./ennead paper --new-key. Check that it is a PAPER key." |
| The switch is refused: open positions or orders | 409 text from the API, shown as it is | "Close everything at the simulator first, then run this again." |
| The database is the demo workspace | `migrate` log: "stays demo" | "This database holds the demo workspace and stays demo. To trade your Alpaca paper account, run ./ennead reset, then ./ennead paper." |
| Out of disk during the build | "no space left on device" | "Docker ran out of disk space. Free space in Docker Desktop (Settings, Resources, or 'Clean up'), then run this again." |
| No terminal for a prompt | stdin is not a terminal | "This step needs you at a terminal." |
| The live key equals the paper key | file comparison | "That is your paper key. Generate a key in your Alpaca LIVE account and run ./ennead live --new-key." |
| `live-check` fails | exit code | Its own output, then "Fix this in Alpaca first. Nothing was started." |

Unknown failures print the failing command's own output and "Run ./ennead logs for more". The
script never retries a different way and never continues after a failed step.

## 8. Docs and README

- **`paper-trading.mdx`** becomes: install Docker Desktop; get the code (clone or ZIP); get an
  Alpaca paper key; run `./ennead paper`; what you will see; everyday commands (`status`,
  `logs`, `open`, `stop`); the error table from section 7; how the crew finds stocks (kept).
  The eleven copy-paste blocks move under one collapsed "Manual setup" heading for developers,
  unchanged in substance.
- **`live-trading.mdx`** becomes: the same red callout; before you start; run `./ennead live`,
  with the banner and the exact `ENABLE LIVE ORDERS` prompt shown; then the browser steps as
  today (Live access 1 to 4, GO LIVE, approvals, mandate); how to stop (`ctl live revoke`,
  `live off`, `stop`); Autonomous live (unchanged). The manual blocks move under "Manual setup".
- Backup and restore keep their `cargo run -p deskctl` form on every page, with a note that
  they are the two commands that still need Rust on the host.
- **`run-locally.mdx`**: Level 4 and 5 point at the two commands. Level 2 (simulator only)
  keeps its manual blocks; a `./ennead demo` command is not part of this design (Q5).
- **`installation.mdx`**: Rust, Node and Python are listed as needed only for development.
- **`index.mdx`** cards and the **README** table: the "You need" column for paper and live
  drops Rust, and the quick start shows `./ennead paper`.
- **`docs/runbooks/live.md`**: the operator commands gain the `./ennead ctl ...` form, and the
  kill procedure mentions `./ennead stop` beside the direct compose command.
- **`deploy/env.example`**: one line saying `./ennead` writes these and how to turn each off.

Every page that mentions live keeps the sentence that Alpaca live has never been exercised
against the real service.

## 9. Tests

All run in CI without keys, without a network and without a real Docker.

1. **shellcheck** on `ennead` (`--shell=sh`), as a new CI step.
2. **Script tests** in `tests/cli/`, plain `sh`, with a stub `docker` first on `PATH`. The stub
   records every argument list to a file and answers from canned text chosen by environment
   variables (migrate log, doctor output, exit codes). Each test uses a temporary copy of
   `deploy/`. Prompts are driven through a pseudo-terminal (`python3 -c 'import pty ...'`,
   present on the CI runners), so the terminal check stays real. Cases:
   - first run: `build`, `init`, `up --build` and `register-setup-token` in that order, with
     all three paper overlays in every compose call;
   - rerun on an existing install: no `init`, no key prompt, the same overlay list;
   - `down -v` never appears in any argument list, in any case, except after `reset` received
     `DELETE MY DESK DATA`; a wrong phrase and a non-terminal both leave no `down`;
   - `reset` is refused when `.env` names the live key file, when the stub reports an
     `account-worker-live` container, and when it reports containers from another directory;
   - with `DESK_LIVE_TRADING=enabled` (and each other interpolated variable) exported by the
     caller, the environment the stub `docker` receives never carries it;
   - a rerun on a live install without `RESTART` runs no `up`;
   - a typed key value never appears in the stub's recorded arguments, in stdout or stderr, or
     in `.env`; it appears only in its secrets file;
   - `.env` after three reruns has exactly one line per key;
   - `live`: without the phrase, with a typo, with lower case, and without a terminal, `.env`
     has no `DESK_LIVE_TRADING` line and the live worker is still started (exits-only); with
     the exact phrase it has exactly one;
   - `paper`, `status`, `open`, `stop` on a live install leave the flag line byte for byte as
     it was, and use the live overlay and profile;
   - `live off` removes the line and recreates the API and the live worker;
   - `live` with equal key id files stops before any `docker` call;
   - `live` when `live-check` fails: `.env` is unchanged and no `up` ran;
   - each row of section 7 that has a detection: the canned failure produces its message and
     a non-zero exit;
   - port 8080 held by this stack's own container is not an error.
3. **Rust unit tests** in `apps/deskctl` for the two additions, in the style of the existing
   `api.rs` tests: `save-paper-setup` selects the paper connection and never a live one, and
   the in-container session is used only when `DESK_API_TOKEN` is unset.
4. **Not covered by CI, done once by hand and recorded:** a real first run on macOS, on Linux
   and under WSL2 with a real Alpaca paper key. The live path against real Alpaca stays
   unexercised, and the docs say so.

## 10. Files

| Path | Change |
|---|---|
| `ennead` (new, repo root, executable) | the script |
| `tests/cli/` (new) | stub `docker` and the script tests |
| `apps/deskctl/src/api.rs`, `main.rs` | in-container session; `connection save-paper-setup` |
| `.github/workflows/ci.yml`, `Makefile` | shellcheck and the script tests |
| `apps/docs/content/docs/getting-started/*.mdx`, `README.md`, `docs/runbooks/live.md`, `deploy/env.example` | section 8 |
| `docs/superpowers/plans/ownership.md` | one slice owning the paths above |

Not touched: contracts, migrations, compose files, `Dockerfile.desk`, the API, the workers, the UI.

## 11. Open questions for the owner

- **Q1. Published images.** The first run builds Rust and the UI locally, which takes many
  minutes and several GB. Publishing `desk` and `desk-research` images from the release
  workflow and pinning them in `release.lock` would cut the first run to a download. Out of
  scope here; `./ennead` would then drop `compose.build.yaml` on a release checkout.
- **Q2. Live broker step.** This design keeps step 1 (Broker) in the app. Should the terminal
  save it instead? I recommend no: it is one of the five steps a person does.
- **Q3. Backup before reset.** `deskctl backup` needs Docker on the host, so it cannot run from
  the image. Should `reset` get a backup first (a script port of the dump, or a container with
  the Docker socket)? Today `reset` deletes without one, behind the typed phrase, and is
  refused when live is set up. Until this is settled, backup and restore are the two commands
  that still need Rust on the host.
- **Q4. Flag on every start.** The flag persists in `.env` once typed. The stricter rule is to
  ask for `ENABLE LIVE ORDERS` on every start of a live install. Safer against a forgotten
  flag, more typing each day. Which one?
- **Q5. `./ennead demo`.** A simulator-only command (no key) would be a few lines on top of
  this. Not requested, so not included.
- **Q6. Typing STOP on a live install.** `./ennead stop` asks for one word before the hard
  stop of the live worker. If you would rather have a kill switch with no prompt at all, say
  so; the direct compose command stays in the runbook either way.
- **Q7. Hidden key id.** The brief asks for hidden input for both the key id and the secret.
  The key id is not secret on its own, and hiding it makes a paste error harder to spot. Keep
  both hidden?

## 12. To verify during implementation

These were not run while writing this design:

- the lowest Compose version that accepts the compose files (`start_interval` suggests 2.20;
  the check in step 1 uses whatever this turns out to be);
- that a fully stopped stack from another checkout cannot be told apart by `reset` (section
  4.1), and whether a cheap ownership check exists;
- that `init` in a container with `--user` and a bind-mounted `deploy/` writes files the
  compose secrets can read on macOS and on Linux;
- that `activate` on a connection that is already active returns `changed: false` even with
  open positions (step 7 skips the switch in that case anyway);
- that `register-setup-token` replaces an unused earlier token;
- the daily scan's actual start time, for the "about 09:00 New York time" sentence;
- the exact text of the worker's log line when Alpaca refuses a key.
