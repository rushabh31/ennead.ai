# Real-service validation run (Alpaca paper + Groq)

Operator-run, never part of CI. Paper only: `DESK_LIVE_TRADING` is never set here, and Alpaca live has never
been exercised against the real service.

- `alpaca.py`: read-only Alpaca paper helper; run it alone to see the clock, whether the account is flat, and
  the ticker it would pick.
- `stack.sh`: throwaway stack on a fresh `desk_it_paper_<time>` database (`up`, `worker`, `research`, `stop`).
  `REAL_RUN_EVIDENCE=1` (or `REAL_RUN_DB=<name>`) keeps one durable database instead: created, migrated and
  seeded on first use; later `up`s migrate it forward and register a new sign-in token, never re-seed.
- `evidence.py [db]` (or `psql -d desk_paper_evidence -f evidence.sql`): every closed Market paper trade with
  strategy, lane, calibration, symbol, filled/planned quantity, gross, fees, LLM, allocated costs, net, times.
  Fixture runs (`run_source = 'fixture'`, which includes `fill_run.py`'s own run) are never counted.
- `fill_run.py [stream|instant] [minutes]`: one fixture run (`SYN:KITE` mapped to a real ticker whose ask is
  at or under the fixture's 50.05 limit), researched by Groq, filled at Alpaca paper, then checked: no sell
  while the entry was open, full-size stop afterwards, no rejected intent, fills booked once, balanced
  postings, no open break, final receipt, cash delta, account flat.

Needs `deploy/secrets/{alpaca_key_id,alpaca_secret,model_groq}`, a built `deskctl` (`DESKCTL=...`, default
`target/bd/debug/deskctl`), the research worker venv, local PostgreSQL, and an open market. State and logs go
to `.stack-state/real-run/` (git-ignored). The throwaway databases it creates are left for inspection; drop them when done (never the durable one).
