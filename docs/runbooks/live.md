# Live runbook

For the person running the Alpaca live worker. The gate itself is described in `CLAUDE.md` ("Live orders are gated, not banned") and in the docs under Live trading.

**Alpaca live has never been exercised against the real service.** Everything below is verified against local mocks only, and live Target 2 has never run against real Alpaca. Treat the first session as a test: smallest limits, one share, the operator at the screen. Record every surprise.

Agents and the research worker can never unlock live, change live limits or widen authority. There is no `deskctl` unlock command, and none will be added: only a person types GO LIVE in the app.

## Operator commands (run on the host, against the Compose stack)

With the one-command setup, run each one inside the API container as `./ennead ctl <command>`, for example `./ennead ctl doctor` or `./ennead ctl live revoke --reason "..."`; no Rust is needed on the host. The exception is `live-check`: `./ennead live` runs it, read-only, before it changes anything. `deskctl backup` and `restore` drive Docker from the host and still need `cargo run -p deskctl --locked --`.

| Command | What it does |
|---|---|
| `deskctl live-check` | Read-only pre-flight of the live account: `GET /v2/account`, `/v2/account/configurations`, `/v2/positions`, `/v2/clock`. Prints the last four characters of the account id, status, `no_shorting`, cash and the position count. Never prints a key, sends no order, unlocks nothing. Exit 1 when the account is not ACTIVE or not USD, `no_shorting` is off, the account holds a short, or any read fails. Reads the key files named by `--key-id-file` / `--secret-file` (or `DESK_ALPACA_LIVE_KEY_ID_FILE` / `DESK_ALPACA_LIVE_SECRET_FILE`), default `deploy/secrets/alpaca_live_key_id` and `alpaca_live_secret`. This is the only command that contacts the real live host. |
| `deskctl worker-health` | The live block of the health report: worker lease, open live venue break, build. Exit 1 when any is unhealthy or unknown. |
| `deskctl doctor` | The whole health report. Adds rows for the live worker, the live venue break, the live build and the GO LIVE baseline. |
| `deskctl breaks` | Open breaks of the paper accounts and the live account. `breaks dispose` resolves one by operator decision. |
| `deskctl live revoke --reason "..."` | Revokes live authority through the same endpoint as the app. Use it when the UI is down. |

## First-session checklist

`./ennead live` does steps 1, 3 and 4 in one go: it asks for the keys (hidden), refuses a live key equal to the paper key, runs `live-check`, writes the file names to `deploy/.env` and starts the live overlay. It sets the flag only if you type `ENABLE LIVE ORDERS` at its prompt, and it never does any step in the app.

1. Put the Alpaca live order key id and secret in two files under `deploy/secrets`, and name them in `deploy/.env` (`ALPACA_LIVE_KEY_ID_FILE`, `ALPACA_LIVE_SECRET_FILE`, and `ALPACA_PAPER_KEY_ID_FILE` for the paper key id: the worker refuses a live key id equal to the paper one). Do the same for the live data key. Never put a key value in `.env`.
2. Leave `DESK_ALPACA_LIVE_SYMBOL_MAP` unset. Market symbols are real tickers. A map that sends a desk symbol to another ticker would buy the wrong stock; the live adapter refuses every entry for such a symbol.
3. `deskctl live-check`. Fix anything it names before going on (account not ACTIVE, `no_shorting` off, a short position, a failed read). A closed market is not a fault.
4. Start the stack with the live overlay: `docker compose -f deploy/compose.yaml -f deploy/compose.live.yaml --profile live up -d`. Without `DESK_LIVE_TRADING=enabled` the live worker runs exits-only (see below); set the flag in `deploy/.env` for entries.
5. `deskctl doctor` and `deskctl worker-health`. All rows should be ok. `live build` must read `release`.
6. In the app, Go live: broker (step 1), paper proof (2), limits (3), authority (4), then type GO LIVE (5). For the first sessions choose the smallest limits, review authority (not automatic) and a session-close expiry. The API reads the live account once at GO LIVE and records what it held (cash and every position) as the baseline. A read that fails refuses the unlock.
7. Approve a strategy version for live (Strategies screen, approve the exact version). All Market manifests ship as draft; a person of the tenant must approve the version. Fixture versions never go live.
8. Activate a live mandate. Order matters: unlock first, then activate (activation needs live access ready).
9. Start one Market run. Approve with the live acknowledgement ("Review live order").
10. Watch the stop reach Alpaca. Flatten by hand when you are done. Compare the receipt with Alpaca's statement, fees included (no fee activity has ever been observed, so fee booking is unproven).
11. `deskctl live revoke --reason "..."` (or Revoke in the app). `deskctl doctor` again; `deskctl breaks`.

## What the operator flag does

- `DESK_LIVE_TRADING=enabled` on the API and the worker allows live entries, with the other gate conditions.
- **Flag off = stops, exits, cancels and flatten only.** A live worker started without the flag still serves existing live exposure: it routes protective stops, target and time-stop exits, cancels and flatten, and books fills. It never sends an entry, it cancels working live entries, and unlock stays refused. With nothing exposed it idles.
- The flag is therefore **not a full kill switch**.

## Kill procedure

In this order. Each step leaves something behind.

1. **Revoke** (`deskctl live revoke --reason "..."` or Revoke in the app). Entries stop at once; entry orders not yet filled are cancelled (unsent ones withdrawn locally, working ones cancelled at the venue). Stops, exits, cancels and flatten keep routing. Positions are not sold. Live access is locked until a person types GO LIVE again.
2. **Flag off**: `./ennead live off`, or unset `DESK_LIVE_TRADING` in `deploy/.env` and recreate the API and the live worker by hand. The worker drops to exits-only: it still supervises existing exposure (stops, exits, flatten) and never sends an entry. Unlock is refused.
3. **Stop the live worker**: `docker compose -f deploy/compose.yaml -f deploy/compose.live.yaml stop account-worker-live`. `./ennead stop` does the same for the whole desk (it asks you to type `STOP` and refuses without a terminal); the direct command above never asks and is the one to use from a script. This is the only hard stop. On a clean stop the worker first cancels every working live entry ("worker stopping"). After that **nothing moves, replaces or supervises anything**: an open position is left on the stop already resting at Alpaca. Place any exit by hand at the venue if you need one, and restart the worker (exits-only is fine) to supervise again.

A killed worker (no clean shutdown) sends no cancel: a working entry keeps working at the venue, and shares it filled stay without a stop until a worker runs again. Restart the worker, or cancel the order at the venue by hand.

## The partly filled entry window

On a real venue a protective sell stop cannot rest while the entry buy for the same symbol is still working: Alpaca refuses it as a potential wash trade. So while an entry is partly filled and its remainder still works, **the shares already bought have no resting stop at the venue**. That is by design of the venue.

- After **30 seconds** of filled shares without a venue stop, the supervisor cancels the remainder of the entry. Once the cancel lands, the stop for the filled shares is placed.
- A fill the stream did not deliver waits for the activity sync (`DESK_RECONCILE_SECS`, 30 s); those shares are real and unprotected meanwhile.
- If the window does not close (an `uncovered_quantity` break stays open), check that the entry cancel reached the venue and that the stop was accepted afterwards.

## Breaks on the live account

Every break below blocks new live entries on the live account. Stops and exits still route. List them with `deskctl breaks`; resolve one only after you have compared the books with the venue (`deskctl breaks dispose <id> --disposition ... --reason "..."`).

| Kind | Severity | Meaning | Action |
|---|---|---|---|
| `venue_unreadable` | critical | The worker could not read the live account several times in a row. | Run `deskctl live-check`. Check the key files, the network and Alpaca's status page. Entries stay blocked until reads succeed again. |
| `unprotected_position` | critical | Held shares have no resting stop beyond the grace of two readings. | Look at the venue: is the entry cancel done and the stop accepted? Place a stop by hand if the worker cannot. |
| `live_baseline_drift` | critical | The venue account differs from what the desk expects given the GO LIVE baseline and its own fills (cash or a position changed outside the desk). | Compare with Alpaca's statement. Someone traded the account outside the desk, or a fill was missed. Resolve the cause, then dispose the break. |
| `foreign_holding` | warning | A position the desk did not open (it was in the baseline, or is outside the desk's instruments). | The desk will not trade or stop it. Decide yourself whether to hold it. |
| `live_exposure_flag_off` | warning | Live exposure exists and the operator flag is off (exits-only is running). | Expected after a kill procedure. Close the exposure, or set the flag again deliberately. |
| `external_activity` with reference `live_venue:alpaca_live` | critical | The worker's venue check refused the account: not ACTIVE, unreadable, shorting allowed, or a different account than GO LIVE read. | Run `deskctl live-check`. Fix the account configuration or the keys. |
| `uncovered_quantity` | critical | Held shares without a stop covering them after the fact. | See "The partly filled entry window". |
| `unknown_submission` | critical | An order was sent and no answer arrived. | The next writer resolves it by lookup; check the order at the venue. |
| `cash_mismatch`, `position_mismatch`, `conflicting_execution` | critical | The books and the venue disagree. | Compare with the venue statement before disposing. |
| `writer_conflict`, `schema_drift` | critical | Two writers, or the venue's reply no longer matches what the adapter expects. | Stop the extra worker; for drift, do not trade until the adapter is checked. |

## Restore behaviour

Restoring a backup (`deskctl restore`) never brings back a live unlock. After the dump is loaded, in one transaction: every account's egress is off, every earlier writer is fenced, and every live account has entries off, its unlock cleared and its live authority revoked ("restored from backup"). `deskctl reconcile --confirm` reconciles and enables the **paper** account only; it skips the live account and says so. To resume exits on the live account after a restore, compare the books with the venue (`deskctl live-check` and Alpaca's own statement), then run the reconcile and egress steps the notice names (needs `admin:operate`). New live entries need GO LIVE again.

## Health and the live worker

- The compose overlay gives `account-worker-live` a healthcheck (`deskctl worker-health --local`). It reads the live writer lease as the worker role (no venue call) and is unhealthy only when the lease has lapsed while a live position is open. Docker marks the container unhealthy; it does not restart it.
- The app shows a stale-worker and a venue-break notice from the same report. If the worker is stale with a position open, the position is on its resting stop and nothing supervises it: restart the worker.
- `DESK_MODE` reads `paper` in Compose even while live is on. `deskctl doctor` accepts that; it is cosmetic.

## Key scope (open decision V-14)

The API container holds the live **order** key only to read the account once at GO LIVE. Narrowing that to a key that can only read is proposed (commented in `deploy/compose.live.yaml`) and is unchanged until the owner agrees. Until then, treat the API container as holding a key that can place orders.
