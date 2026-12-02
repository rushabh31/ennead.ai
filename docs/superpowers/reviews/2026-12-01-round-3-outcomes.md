# Round 3 outcomes: status of every finding, 2026-12-01

Read-only audit of the uncommitted tree on top of `932e8a6`, against `2026-12-01-real-run-and-review-round-3.md`. Of 87 audited rows: **56 FIXED, 7 PARTIAL, 5 OPEN, 2 DECISION, 1 NOT A DEFECT, 16 IN PROGRESS (W3)**. Nothing was built or run for this audit. What was read: the function bodies of the storage, broker and account-worker fixes named below, and the assertions of the tests for A1 and R-D 1; for the other rows the fix was located in the code and the cited test was confirmed to exist by name, without reading its assertions. The last full Rust run on record (`full_rust2.log`, 17:54) shows every Rust test binary passing and one clippy error in `services/account-worker/src/ingest.rs:238` (type complexity); no run record was checked for the Python and web tests cited, and files changed after 17:54 by the three wave-3 agents are not covered. **Alpaca live has never been exercised against the real service.** This audit checked nothing against real Alpaca or a real model provider; rows whose fix rests on an assumption about the real API say so.

How rows are counted: a finding reported by two reviewers is one row under its first id, and the alias row points to it (A1 = R-A 1 = R-D 2; R-A 2 = R-E 3; R-A 5 = R-D 4; R-B 1 = R-H 6; R-B 4 = R-H 7; R-B 5 = R-D 12; R-E a = R-G 1; R-G 4 = R-H 2; G2 = R-F F6; G3 = R-F F9; G4 = R-F F8). Three findings are split in two rows because only one part is with wave 3 (R-A 2, R-G 4, R-G 11). The full text of the minor findings is not in the review file; it was taken from the eight reviewers' reports in the lead session's transcript. Line numbers are those of the tree at audit time and will move.

## Found by the real run

| id | finding | status | evidence |
|---|---|---|---|
| A1 (= R-A 1, R-D 2) | A stop sent while the entry still works is refused as `wash_trade`; after two refusals the run is never protected; the uncovered break stays open when flat | FIXED | On a real venue no sell leaves while the run's entry works: `sell_frozen` / `entry_working`, `crates/storage/src/dispatch.rs:268-297` (simulator exempt, so fixtures are unchanged; an entry cancel is never frozen). A wash refusal caused by the run's own entry does not use the budget, and the budget restarts after each buy fill: `protection_rejections`, `wash_trade_pending`, `positions.rs:586-622`. The entry's remainder is cancelled after 30 s uncovered or when a sell waits: `supervise_tx`, `positions.rs:1390-1407`. The break resolves when flat: `watch_coverage` `positions.rs:1766`, `close_if_flat`. Tests: `wash::wash_trade_refusals_never_use_the_budget_and_protection_follows_the_entry`, `flat::the_uncovered_break_resolves_when_the_position_is_flat` (`crates/storage/tests/fix_pos.rs`); `wash_trade::a_stop_waits_for_the_entry_but_its_cancel_does_not` (`fix_r3_dsp.rs`); `coverage::the_remainder_of_a_part_filled_entry_is_cancelled_when_uncovered`, `coverage::the_waiting_stop_is_resized_by_the_completing_fill` (`fix2_st.rs`); mock refuses like Alpaca: `a_stop_while_the_entry_works_is_refused_as_a_wash_trade_and_is_a_business_rejection` (`crates/brokers/tests/fix_r3_brk.rs`); proof rewritten: `tests/acceptance/tests/market_proofs.rs:444-472`. Consequence by design: part-filled shares have no venue stop for up to 30 s (documented in `deploy/compose.live.yaml` header). |
| G1 | `response_schema()` sent a dangling `#/$defs/TapeKind`; Groq answered 400 | FIXED | `services/research-worker/src/research_worker/gateway/registry.py:136` (`response_schema`). Test: `test_every_ref_in_the_response_schema_resolves` (`tests/test_response_schema.py`). |
| G2 (= R-F F6) | A model chose a tape kind the DB CHECK does not store; API answered 500 and the run stuck | FIXED | Ruling 1: "Stored role events keep the seven stored kinds … the worker validates that so the gateway's repair turn runs, and the API answers 422 `VALIDATION`, never 500." Server accepts only Observe, Decision, Review: `services/desk-api/src/research/role_output.rs:244`; test `research_display_kind_is_limited_to_what_a_role_may_store` (same file, :304). Worker limits the kind per role (`ROLE_KINDS`, `registry.py:66-70`, all inside the server's three) and turns a 422 into `SCHEMA_FAILURE`; tests `test_schema_limits_display_kind_to_stored_kinds_of_the_role`, `test_out_of_range_display_is_repaired_once`, `test_a_desk_validation_refusal_on_append_is_a_schema_failure_not_a_retry` (`tests/test_round3_rw.py`). No migration widened the CHECK. Contract text for the three kinds: with wave 3 (R-G 11). |
| G3 (= R-F F9) | The provider's error body is discarded | FIXED | `_refuse`, `gateway/providers.py:283` keeps code, type, param and a message cut to 300 characters; for 401/403 only code and type. Tests: `test_provider_error_detail_is_kept_and_sanitised`, `test_an_auth_failure_keeps_only_code_and_type`, `test_provider_error_reaches_the_route_note`. |
| G4 (= R-F F8) | The coordinator's `deadline_ms` is model text and can abstain the run | FIXED | Floor `MIN_DEADLINE_S` at `graph/build.py:462-463`. Test: `test_a_tiny_model_deadline_does_not_abstain_the_run`. |
| G5 | `paper.technical_analyst` and `paper.portfolio_planner` failed 4 of 4 metered tests on `openai/gpt-oss-120b` | PARTIAL | Schema hints (decimal strings, copy the ref exactly) and one repair turn in the metered test were added (`models.py`, `checks.py`); tests `test_schema_tells_a_model_how_to_write_decimals_and_cite`, `test_a_decimal_written_as_a_number_is_a_validation_failure`. Open: the cause was diagnosed from code, and nothing in the tree shows the two profiles passing the metered test on the real model afterwards. |
| G6 | The seeded Groq model `groq-reasoning-demo` is not a Groq model, and a provider edit must keep it listed | OPEN | Still seeded: `crates/storage/src/seed.rs:95`, `providers.rs:530`; the retention rule is unchanged (`RETAIN_MODELS`, `providers.rs:19, 264`). It overlaps R-F F3 and F4, which wave 3 is working on in the same files; G6 itself is on nobody's list. |

## R-A: Alpaca order execution

| id | finding | status | evidence |
|---|---|---|---|
| R-A 1 | Wash-trade refusal; exits sent while the entry cancel is pending | see A1 | |
| R-A 1, refused scale-out | A scale-out exit that the venue refuses is lost for good, because `scale_out_done` is set before the exit is sent | OPEN | Nothing sets `scale_out_done` back: it is set when the exit is queued (`supervise_tx`, `positions.rs:1428`) and no code in `crates/storage/src` clears it. The run's own working entry can no longer cause the refusal (see A1), but any other refusal still can, for example another run's working buy on the same symbol, which `sell_frozen` does not look at. |
| R-A 2 (= R-E 3), map and entries | The reverse symbol map renames a Market run's fills, orders and positions | FIXED | Reports keep the desk symbol of the order that was sent (`remember_intent`, `desk_symbol`, `crates/brokers/src/alpaca.rs:895-925`); an entry under a venue symbol the map gives to another desk symbol is refused `venue_symbol_taken` (`alpaca.rs:877-888`; sells, stops and cancels never); a map with a chained or shared venue value is refused at construction. Tests: `an_order_keeps_the_desk_symbol_it_was_sent_for`, `an_entry_under_a_venue_symbol_the_map_gave_another_desk_symbol_is_refused`, `a_map_whose_venue_symbol_is_another_desk_symbol_is_refused` (`fix_r3_brk.rs`). |
| R-A 2, restart gap | After a restart a position is reported under the synthetic symbol again | IN PROGRESS (W3) | Not audited. |
| R-A 3 | Prices sent with 8 decimals may be refused | NOT A DEFECT | The real paper run: Alpaca accepted `limit_price` "50.05000000". Unchanged, with a comment in `submit`. |
| R-A 4 | A streamed fill's price and quantity may be the order's cumulative average | FIXED | `derive_execution`, `alpaca.rs:1376-1401`: from the change in `filled_qty` and notional, taken only when it equals the event's own price or has at most 4 decimals; otherwise the FILL activity wins. Tests: `stream_fills_carry_each_executions_own_price_and_quantity`, `a_stream_fill_the_adapter_cannot_derive_defers_to_the_fill_activity`, `a_stream_price_derived_from_a_rounded_average_never_conflicts_with_the_activity`. The real stream semantics are still unverified. |
| R-A 5 (= R-D 4) | An unknown entry whose lookup says "not found" is never resolved | FIXED | `lookup_tx`, `dispatch.rs:1873-1925`: after the intent's wall-clock expiry plus 600 s one cancel by client id is queued, and the next "not found" ends it as expired, releases the reservation and resolves the break. Test: `unknown_entry::a_lapsed_entry_the_venue_never_shows_is_ended` (`fix_r3_dsp.rs`). Not done from R-D 4: sends in flight at shutdown are still dropped (they become unknown and go through this path). |
| R-A 6 | Any foreign open order is a critical break | FIXED | `compare_shared_venue_with`, `crates/storage/src/reconcile.rs:539, 825-834`: critical only with the `desk-` prefix, on a held or worked instrument (id, bare ticker or mapped venue symbol), or with no symbol; else a warning that escalates later. The worker passes each open order's symbol and its symbol map (`services/account-worker/src/reconcile.rs:209-262`, `compare_shared_venue_mapped`). Tests: `foreign_orders::only_orders_near_the_desk_are_critical`, `escalation::a_warning_escalates_when_the_desk_works_the_instrument` (`fix_r3_dsp.rs`), `foreign::a_foreign_order_under_the_mapped_venue_symbol_is_critical` (`fix2_st.rs`). |
| R-A 7 | A refused replace opens an uncovered break that never clears when flat; a refused shrink opens it too | FIXED | Resolved when flat (`close_if_flat` `positions.rs:2294`, `watch_coverage`); `uncovered` (`positions.rs:1653`) opens nothing while the stop still covers the shares. Tests: `flat::the_uncovered_break_resolves_when_the_position_is_flat`, `flat::a_refused_shrink_of_a_covering_stop_opens_no_break` (`fix_pos.rs`), `shrink::a_refused_shrink_opens_no_uncovered_break` (`fix_r3_dsp.rs`). No test for a refused growth of a part-filled stop. |
| R-A 8 | `forbidden()` reads business 403s as expired credentials | FIXED | `alpaca.rs:677-686`. Test: `only_the_authentication_code_or_a_bare_forbidden_expires_the_session` (`alpaca.rs:2118`). |
| R-A 9 | A fractional foreign order makes the stream reconnect | FIXED | Skipped and logged, `alpaca.rs:1447-1457`. Test: `a_fractional_stream_fill_of_a_foreign_order_is_skipped_not_a_reconnect`. |
| R-A 10 | Paper does not check the venue's no-shorting setting | IN PROGRESS (W3) | Not audited. |
| R-A 11 | Read volume: the whole FEE history on every fill listing; several syncs per sweep; a read 429 aborts the sweep | PARTIAL | Fixed: a failed sweep no longer stops stops, exits and cancels (see R-D 7), and order lookups are skipped when the fill sync failed (`services/account-worker/src/reconcile.rs`, no test). Open: the fee cursor was added and then removed on purpose, because it lost corrections: `readable_fees`, `alpaca.rs:1297`, reads the whole history on every listing again (test `every_fill_listing_reads_the_whole_fee_history_so_a_canceled_fee_is_seen`), and the sync still runs several times per sweep. |
| R-A 12 | A refused replace may be read as a refused stop | FIXED | `current_order`, `alpaca.rs:1113-1119`: `replaced_by` is followed only when the status is `replaced`. Test: `replaced_by_is_followed_only_for_a_replaced_order`. |

## R-B: live gate

| id | finding | status | evidence |
|---|---|---|---|
| R-B 1 (= R-H 6) | A restore brings back a revoked live unlock and leaves live exits without egress | FIXED | `POST_RESTORE_FIXUP`, `apps/deskctl/src/compose.rs:244-260`: unlock cleared, revoked "restored from backup", live entries off, egress stays off; restore refuses while any container of the project runs (`compose.rs:292`); `reconcile --confirm` names each skipped live account and how to enable its exits (`api.rs:742-754`). Tests: `restore_fixup_revokes_a_live_unlock_and_keeps_egress_off`, `restore_refuses_while_any_container_runs` (`compose.rs`), `a_skipped_live_account_is_named_with_the_way_to_enable_exits` (`api.rs`). Live exits after a restore still need two manual API calls. |
| R-B 2 | `check_strategy` passes a Market version whose manifest says approved with a reviewer, with no approval by a person of the tenant | DECISION | HANDOFF §3: "The live strategy rule is structural: any Market-manifest version a person approved, plus gates a–d. Fixture versions never go live. Keep it as is (confirmed)." The code is unchanged (`check_strategy`, `crates/storage/src/live_access.rs:532-556`: manifest status plus reviewer, or `tenant_approved`). The decision still to state: does "a person approved" include a manifest file marked approved on disk, which no person of the tenant approved in the app? Today every Market manifest is draft, so the branch is not reachable. |
| R-B 3 | A replayed revoke can hide a later unlock | FIXED | `write_idem`, `live_access.rs:1204-1260`: a stored revoke is replayed only when the account is found locked under the row lock; otherwise revoke runs again. Test: `a_replayed_revoke_still_revokes_an_account_unlocked_since` (`crates/storage/tests/live_access.rs:917`). |
| R-B 4 (= R-H 7) | The "live key must not be the paper key" check never runs in Docker | FIXED | `live_key_differs_from_paper`, `services/account-worker/src/lib.rs:121`, refuses to start on an unreadable or empty paper key id; `deploy/compose.live.yaml:103` makes `ALPACA_PAPER_KEY_ID_FILE` required. Test: `the_live_key_check_needs_a_readable_nonempty_paper_key_id` (`lib.rs:3623`). The overlay was not run through `docker compose config`. |
| R-B 5 (= R-D 12) | After a restart an exposed account with an ambiguous binding is not served | PARTIAL | Paper: fixed, the exposed candidate is served behind a critical break; test `an_exposed_account_with_an_ambiguous_binding_is_taken_after_a_restart` (`lib.rs:3828`; `start()` itself is not tested). Open: a live worker still refuses to start on a binding conflict. That is the owner's decision (it changes when a live worker may start). |
| R-B 6 | The live check runs before the reads and the recheck, so the window is wider than documented | FIXED | `preflight`, `services/account-worker/src/dispatch.rs:45-120`: `live_refusal` (:115) now runs after `run_state`, `adapter_for` and `recheck` (:91), immediately before the send. No test (the conditions are unchanged, only the order). |

## R-C: storage, ledger, tenancy

| id | finding | status | evidence |
|---|---|---|---|
| R-C 1 | FIFO lot matching across runs loses realized P&L on per-run receipts | FIXED | `open_lots_for`, `crates/storage/src/ledger.rs:71-96`: a sell closes its own run's lots first, then the mandate's. Tests: `a_sell_closes_the_lots_of_its_own_run_first`, `a_sell_beyond_its_own_lots_falls_back_to_the_mandate_fifo` (`crates/storage/tests/fix_ledger.rs`). |
| R-C 2 | Re-activating a mandate resets its allocation | FIXED | `mandates.rs:648-685`: `available + (capital - old)`, Conflict when below the commitment or above account cash. Tests: `mandate_capital::reactivation_carries_the_capital_delta`, `capital_below_the_commitment_or_above_the_cash_is_refused`, `capital_above_the_account_cash_is_refused` (`fix_r3_dsp.rs`). |
| R-C 3 | Quarantined fills never reach the ledger | FIXED | `journal_unbooked_cash`, `booking.rs:491` (called at :585 and :710): the cash is journalled as `external_activity`, the break stays; a sell before its episode waits for the next sync. Tests: `a_quarantined_fill_still_moves_the_ledger_cash`, `an_oversold_fill_is_journalled_and_a_sell_before_its_episode_waits` (`fix_ledger.rs`). |
| R-C 4 | GO LIVE can leave zero cash after a pre-unlock model charge | FIXED | Opening cash is blocked only by cash-moving journals and executions, `live_access.rs:1929`. Test: `a_model_charge_before_go_live_does_not_block_opening_cash` (`tests/live_access.rs:957`). |
| R-C 5 | Opening-day venue fees are flagged, never booked | FIXED | `note_unattributed_fee_fenced` / `activity_instant`, `booking.rs:905, 965-968, 1782`: a fee stamped after the opening instant is booked. Test: `an_opening_day_fee_dated_after_the_opening_is_booked` (`fix_ledger.rs`). The time zone of the activity-id stamp is an assumption (America/New_York), not verified against the real API; wave 3 is adding the activity's own `transaction_time`. |
| R-C 6 | Append-only is not enforced in the DB for several audit tables | FIXED | `db/migrations/0028_append_only_books.sql:11-15`. Test: `the_books_that_must_be_append_only_refuse_updates` (`fix_ledger.rs`). `contracts/db/schema.sql` regeneration is with wave 3. |
| R-C 7 | Migration comments claim "no long lock", but VALIDATE runs in the same transaction; 0015 and 0024 scan under an exclusive lock | OPEN | Not addressed. Migrations 0001-0026 are frozen and unchanged, and no later migration or note corrects the claim. |

## R-D: account worker and pure crates

| id | finding | status | evidence |
|---|---|---|---|
| R-D 1 | An order is ended as cancelled while the venue reports more filled than booked; the late fill opens a position nothing supervises | FIXED | `lookup_tx`, `dispatch.rs:1973-1982`: not ended while `filled_qty` exceeds the booked quantity; the venue's final status is stored so the hold does not freeze the run's sells (`entry_working`, `dispatch.rs:268-279`). A buy fill on a terminal run reopens the clock (`on_fill`, `positions.rs:2114-2118`). Tests: `late_fill::an_order_is_not_ended_over_unbooked_shares`, `late_fill::a_venue_ended_entry_does_not_freeze_the_runs_sells`, `late_buy_on_terminal_run::a_buy_fill_on_a_terminal_run_reopens_supervision` (`fix_r3_dsp.rs`). |
| R-D 2 | Stop refused while the entry works | see A1 | |
| R-D 3 | An order can stay `submitting` until restart | FIXED | `abandon_stale_in_flight`, `dispatch.rs:1690`; called on the reconciler tick, `services/account-worker/src/lib.rs:1010`. Test: `stale_attempts::a_stale_in_flight_attempt_becomes_unknown`. |
| R-D 4 | Unknown entry with a 404 lookup | see R-A 5 | |
| R-D 5 | A cancel with unknown outcome is dropped | FIXED | `lookup_tx`, `dispatch.rs:2047` (`last_cancel_unknown` queues the cancel again). Test: `cancel::an_unknown_cancel_is_sent_again`. |
| R-D 6 | Flatten is refused for good once a held run reaches its last bar | FIXED | `flatten_inputs`, `crates/storage/src/orders.rs:710-729`: the "Market is closed" gate counts simulator positions only. Test: `a_flatten_on_a_real_venue_is_not_blocked_by_the_runs_last_bar` (`crates/storage/tests/fix_last.rs:111`). The venue's own session is not read; a sell sent while the venue is shut waits there. |
| R-D 7 | Takeover recovery is all-or-nothing | FIXED | `sweep_best_effort`, `services/account-worker/src/lib.rs:708-750`: a failed sweep opens a critical break and the pass goes on; if the break cannot be recorded the pass fails. Tests: `a_takeover_with_an_unreadable_venue_keeps_the_account` (:3780), `a_failed_sweep_whose_break_cannot_be_recorded_fails_the_pass` (:3808). |
| R-D 8 | A stop that never reaches the venue raises no page | FIXED | `watch_coverage`, `positions.rs:1750-1820`: after 30 s uncovered the critical break opens (real venue: always, measured on wall time passed in; simulator: only after a recorded refusal). Tests: `stale::protection_that_never_reaches_the_venue_pages_after_thirty_seconds` (`fix_pos.rs`), `coverage::uncovered_shares_page_on_a_real_venue_without_a_refusal`, `coverage::the_simulator_pages_nothing_without_a_refusal` (`fix2_st.rs`). |
| R-D 9 | Two processes with the same `DESK_WORKER_ID` both take the lease | FIXED | `worker_id_from`, `lib.rs:38, 310`: a per-process suffix. Test: `a_configured_worker_id_gets_a_per_process_suffix` (:3758). A restart under the same id now waits for the lease to lapse (up to 30 s). |
| R-D 10 | With more than one tenant the paper worker never records its read | FIXED | `look_for_paper_binding`, `lib.rs:1155-1166`. Test: `every_configured_waiting_account_gets_the_paper_read` (:3444). |
| R-D 11 | Clock moves and abstain are made after the lease check without the epoch | FIXED | `advance_if_fenced`, `settle_bar_fenced`, `market_tick_fenced` (`crates/storage/src/clock.rs:247, 434, 637`), `abstain_fenced` (`decisions.rs:2089`); the worker calls them (`driver.rs:89-152`, `settle.rs:28, 66`). Test: `fenced_clock::a_fenced_writer_cannot_move_the_clock_or_abstain` (`fix_r3_dsp.rs`). |
| R-D 12 | A restarted worker is stricter than a running one | see R-B 5 | |

## R-E: market data and Market runs

| id | finding | status | evidence |
|---|---|---|---|
| R-E a (= R-G 1) | Production scoring is `NoCalibration`: every Market run abstains and live can never place an entry | DECISION | Ruling 3: "No calibration for Market runs is the owner's open decision. Do not inject a scoring source." Unchanged: `services/desk-api/src/lib.rs:57`. |
| R-E 1 | News requests send `limit=1000` | FIXED | `NEWS_PAGE_LIMIT = 50` with a compile-time range check, `crates/brokers/src/alpaca_news.rs:31-32, 102`. Test: the news request is matched on `limit=50` (`crates/brokers/tests/alpaca_data.rs:435`). |
| R-E 2 | Market runs ignore the mandate's `allowed_symbols` | FIXED | `start_in_tx`, `crates/storage/src/market_runs.rs:359-366` (`NOT_IN_UNIVERSE`). Test: `a_symbol_outside_the_mandates_allowed_symbols_is_refused` (`crates/storage/tests/market_run_start.rs:211`). A mandate with the default fixture list can trade no real symbol until the user edits it. |
| R-E 3 | Reverse symbol map | see R-A 2 | |
| R-E 4 | A quiet IEX symbol reads stale with a healthy poller | FIXED | Migration `0029_market_quote_confirmation.sql`; `record_quotes` and `staleness` (`crates/storage/src/market_data.rs:284, 639`) measure from the last confirmation, up to a ceiling of 10 x the quote age, at most 15 minutes (`confirmation_ceiling_ms`, :630). Tests: `a_repolled_unchanged_quote_stays_fresh_until_the_poller_stops` (:528), `a_confirmed_frozen_quote_goes_stale_at_the_ceiling` (:686) in `crates/storage/tests/market_data.rs`. |
| R-E 5 | Universes over 100 symbols fail every feed | PARTIAL | Code fixed: `MAX_UNIVERSE = 100`, `crates/market/src/universe.rs:10`; test `crates/market/tests/market_data.rs:244-257` (100 accepted, 101 refused). Open: the docs still say "At most 200 symbols (`MAX_UNIVERSE`)" (`apps/docs/content/docs/trading/market-data.mdx:36`). The contract names no limit. |
| R-E 6 | Bar backfill can exceed the data rate limit | FIXED | Worker: a symbol with no stored bar no longer repeats the 8 h backfill on every poll, and a symbol is marked read only after its bars are stored (`services/account-worker/src/ingest.rs`); test `a_symbol_without_bars_does_not_repeat_the_full_backfill_every_poll` (`tests/fix_mkt2_ingest.rs:153`); the mark-after-store step has no test. Client: reset headers were already honoured (`alpaca_data.rs:315-330`). |
| R-E 7 | A 403 for an uncovered feed is recorded as an auth failure | FIXED | `FEED_NOT_COVERED`, `alpaca_data.rs:196, 248`, with a 60 s backoff per path. Test: `a_403_for_an_uncovered_feed_is_a_refusal_with_backoff_and_a_bare_forbidden_is_auth` (`tests/alpaca_data.rs:519`). |
| R-E 8 | A universe can end up with mixed feeds: a symbol added without `feed` is stored as `iex`, and the connection's feed is the first symbol's | OPEN | The defect as reported is still there: the universe insert sets no feed, so a new row takes the column default `iex` (`market_data.rs:58-63`), and `universe_feed` still reads the first symbol's feed (:204-216). What was changed instead is the feed label on stored quote, trade and bar rows, and a batch from another feed is discarded (test `stored_rows_carry_the_requests_feed_and_other_feeds_are_discarded`). |
| R-E 9 | Halt and quote condition codes are ignored | IN PROGRESS (W3) | Not audited. |
| R-E 10 | Sizing depends on IEX-only volume | IN PROGRESS (W3) | Not audited. |

## R-F: research worker and model providers

| id | finding | status | evidence |
|---|---|---|---|
| R-F F1 | 429 and 5xx from a provider are never retried | FIXED | `providers.py:300-304` (retryable, wait from `Retry-After` or the rate-limit reset headers), `registry.py:439-440`; a wait above the cap or the remaining deadline goes to the next route at once. Tests: `test_429_is_retried_after_the_providers_wait`, `test_a_wait_that_does_not_fit_the_deadline_goes_to_the_next_route_at_once`, `test_a_long_provider_wait_is_never_slept_even_without_a_deadline`, `test_attempts_are_bounded_by_max_attempts`. |
| R-F F2 | A provider-side schema rejection bypasses the repair turn | FIXED | `ProviderReplyInvalid`, `providers.py:290-291`, `registry.py:418`. Tests: `test_json_validate_failed_feeds_the_repair_turn`, `test_a_refused_tool_call_feeds_the_repair_turn`, `test_json_validate_failed_twice_is_a_schema_failure`. That such a reply settles `failed_unbilled` is a ruling the owner has not confirmed. |
| R-F F3 | Reasoning control per provider type; only a fake Groq model in the catalog | IN PROGRESS (W3) | Not audited. |
| R-F F4 | Editing a provider retargets published profiles with no re-test | IN PROGRESS (W3) | Not audited. |
| R-F F5 | `display.bar` up to 389 accepted by the worker, refused above 23 by the server | FIXED | `response_schema(role, last_bar)` and `_last_bar`, `registry.py:136-159, 473-474` (0..23 on a fixture run). Tests: `test_schema_bar_range_follows_the_clock`, `test_out_of_range_display_is_repaired_once`, `test_out_of_range_display_twice_is_a_schema_failure`. |
| R-F F6 | Model text chooses the tape line kind | see G2 | |
| R-F F7 | The server never checks `proposal.evidence_refs` | IN PROGRESS (W3) | Not audited. |
| R-F F8 | Model-chosen `deadline_ms` | see G4 | |
| R-F F9 | Provider error body thrown away | see G3 | |
| R-F F10 | Unknown cost stays `pending` for ever | IN PROGRESS (W3) | Not audited. |
| R-F F11 | The price table is parsed as binary floats | FIXED | `load_price_table`, `gateway/usage.py:45-79` (`parse_float=Decimal`, `PriceTableError`, non-finite and negative prices refused). Tests: `test_price_table_parses_with_decimal`, `test_price_table_errors_name_the_bad_key`, `test_price_table_rejects_non_finite_and_negative_prices`. |
| R-F F12 | Abstained Market runs still buy a News analyst call | IN PROGRESS (W3) | Not audited. |
| R-F F13 | Observed latency is accepted but never stored | IN PROGRESS (W3) | Not audited. |
| R-F F14 | A billed reply is lost if settle or append fails | IN PROGRESS (W3) | Not audited. |

## R-G: desk-api and contracts

| id | finding | status | evidence |
|---|---|---|---|
| R-G 1 | No Market run can produce a proposal in production | see R-E a | |
| R-G 2 | A failed Alpaca probe still stamps the broker read | FIXED | `look_for_paper_binding`, `services/account-worker/src/lib.rs:1128-1166` (`read_ok`). Test: `a_failed_paper_probe_records_no_broker_read` (:3424). |
| R-G 3 | `PUT /market-universe` on the live connection needs no `live:unlock` and does not re-lock | FIXED | `put_universe`, `services/desk-api/src/routes/market.rs:139-162`; `relock_for_connection`, `crates/storage/src/live_access.rs:1151`. Tests: `platform_market_universe_of_the_live_connection_needs_live_unlock` (`market.rs:346`), `a_universe_change_relocks_only_the_live_connection` (`crates/storage/tests/live_access.rs:588`). |
| R-G 4 (= R-H 2), mode, flag, live egress | The health report hard-codes `mode: paper` and `egress.live: disabled`; `deskctl doctor` reports live as off | PARTIAL | API fixed: `mode` is the configured mode, `live_trading` is the flag, `egress.live` follows `live_ready`, and a `live` block is added (`services/desk-api/src/routes/admin.rs:139-209`); test `health_report_states_the_operator_flag_and_live_egress` (`platform/tests/admin.rs:27`). Open: `deskctl doctor` still counts `mode == paper` and `egress.live == disabled` as the healthy values (`apps/deskctl/src/api.rs:188-191, 245-248`, pinned by the test at :1101), so an unlocked live installation is shown truthfully but as a failed check. |
| R-G 4, `feed.kind` | `feed.kind` hard-coded `fixture` | IN PROGRESS (W3) | Not audited. |
| R-G 5 | The rate-limit exemption for `/mandates/*/pause` also covers resume | FIXED | `set_mandate_paused`, `routes/mandates.rs:188-189`, charges a resume through `ratelimit.rs:185`. Test: `rate_limit_is_per_tenant_and_spares_risk_pauses` (`platform/tests/identity.rs:198-213`). |
| R-G 6 | A retried GO LIVE reads the live broker before the idempotency key | FIXED | `replay_unlock` before `read_broker`, `routes/live_access.rs:286-302`; `live_access.rs:1287`. Test: the replay part of `platform_unlock_needs_shorting_off_at_the_live_broker` (route file). |
| R-G 7 | The "paper proof" step can be satisfied by simulator trades | OPEN | Unchanged: `paper_proof`, `crates/storage/src/live_access.rs:176-198`, requires `execution_source = 'alpaca_paper'` only for Market runs; a closed fixture run filled by the simulator still completes step 2. Needs either that requirement for every run or a new label for the step. |
| R-G 8 | CSRF defence rests only on `SameSite=Strict` | FIXED | `services/desk-api/src/origin.rs:34-75`: a cookie write from a foreign origin is 403; only a real Bearer is exempt; optional `DESK_ALLOWED_ORIGIN`. Tests: `a_cookie_write_from_a_foreign_origin_is_refused` (`platform/tests/identity.rs:240`), `only_a_real_bearer_token_is_exempt` (`origin.rs:156`). |
| R-G 9 | `PUT /guards` lets a `risk:pause` session switch guards off | FIXED | `routes/guards.rs:47-66`, compared inside the save's transaction. Test: `trading_guards_switching_off_needs_mandate_activate` (`guards.rs:208`). No concurrency test. |
| R-G 10 | SSE streams poll for ever, never end, have no cap | FIXED | `routes/sse.rs:33-58, 247-255`: 16 streams per session, `end` after a terminal run has been silent for 120 s. Tests: `a_terminal_run_ends_its_stream` (:257), `a_session_has_a_stream_cap` (:316) in `platform/tests/sse.rs`; web: `src/__tests__/book/receipt-stream-end.test.tsx`. The once-a-second poll per open stream is unchanged. |
| R-G 11, receipt environment | `BookEnvironment` is ignored on the receipt routes | FIXED | `routes/economics.rs:109, 124, 165`. Tests: `economics_usage_review_and_receipt_flow` (`economics/tests.rs`); web sends the book: `in the live book every receipt read carries environment=live` (`apps/desk-web/src/__tests__/book/receipts.test.tsx:103`). |
| R-G 11, contract text | Four contract mismatches and the `{presetKey}` / `{key}` name | IN PROGRESS (W3) | Not audited. |

## R-H: web UI, deploy, deskctl

| id | finding | status | evidence |
|---|---|---|---|
| R-H 1 | The Docker live worker can never start | FIXED | `apps/deskctl/src/main.rs:39` accepts `alpaca-live`. Tests: `the_worker_accepts_the_live_gateway_but_not_unknown_ones` (:472), `the_live_worker_without_the_operator_flag_starts_exits_only` (:488, user decision D3). Never started against real Alpaca live. |
| R-H 2 | `deskctl doctor` reports live as off | see R-G 4 | |
| R-H 3 | A row's Flatten flattens the whole account | FIXED | `apps/desk-web/src/screens/book/FlattenDialog.tsx:52, 93-98`: with more than one line the title is "Flatten all positions", each line names its symbol, every cancel leaf is listed. Tests: `two open positions: not titled as one instrument, each line labelled, every cancel leaf listed`, `one position keeps the reference title and rows` (`src/__tests__/book/orders.test.tsx:110, 119`). |
| R-H 4 | Success toasts run ahead of the server | PARTIAL | Flatten: "Flatten requested", receipt only when the run is Closed (`FlattenDialog.tsx:71-80`; test `orders.test.tsx:125`). Cancel: "Cancel requested for n working order(s)." (`screens/guard.tsx:85-87`; test `guard.test.tsx:85-96`). Open: approve still announces "… order approved. Entry submitted." when the entry is only admitted (`src/room/decisions.ts:139`). That string is the Ennead_10 mock's own, so changing it is a deviation from "exact as is" that needs a ruling. |
| R-H 5 | Cancel disabled for a partly filled entry | FIXED | `screens/guard.tsx:45-46`. Test: `R-H 5: a partly filled entry with shares still working can be cancelled` (`guard.test.tsx:99`). |
| R-H 6 | Restore over live state | see R-B 1 | |
| R-H 7 | Live key check never runs in Docker | see R-B 4 | |
| R-H 8 | The client uppercases the GO LIVE phrase | FIXED | `screens/admin/Stepper.tsx:125, 146`: the text is sent as typed and the button needs an exact match. Test: `typing go live, then replacing it with GO LIVE …` and the cases after it (`src/__tests__/admin/golive.test.tsx:92-140`). |
| R-H 9 | The book label can run one frame ahead of the data | IN PROGRESS (W3) | Not audited. |
| R-H 10 | `deskctl replay` does not check where the account routes | FIXED | `require_simulator`, `apps/deskctl/src/api.rs:514-545`. Test: `replay_runs_only_against_the_simulator`. |
| R-H 11 | Nothing refuses a superuser or BYPASSRLS connection | FIXED | `apps/deskctl/src/main.rs:244` (checked before `serve` and `worker`). Test: `a_superuser_or_bypassrls_role_is_refused_and_the_application_roles_pass` (:526). |
| R-H 12 | Network isolation claims are broader than reality | PARTIAL | `deploy/compose.yaml:118-124` now says the API is on `front` with outbound access and how ollama is reachable. Open: the sentence the reviewer cited, "Outbound access for the live worker only.", still stands in `deploy/compose.live.yaml:99`, and the topology is unchanged (the API keeps outbound access in every topology; research still reaches ollama on `front`). |
| R-H 13 | Performance copy says fixture trades and simulated results | IN PROGRESS (W3) | Not audited. |
| R-H 14 | Makefile runs `uv run pytest` without `--frozen` and `cargo test --workspace` | FIXED | `Makefile:17` uses `uv run --frozen pytest`; `cargo test --workspace` stays on purpose as the documented heavy `make ci` step, with a comment (`Makefile:12-15`). No test. |

## Other

| id | item | status | evidence |
|---|---|---|---|
| schema.sql | `contracts/db/schema.sql` lacks migrations 0026, 0028, 0029 (and 0030) | IN PROGRESS (W3) | Not audited. |

Seen while auditing, not findings of the review: `db/migrations` has no `0027` (left out on purpose: the migrator applies an unapplied older version, and the number is kept for the live-readiness work); the last full run's clippy step failed on `services/account-worker/src/ingest.rs:238`.

## Addendum: what changed after this audit (later the same day)

The tables above are the audit as written. These items were worked on afterwards; this section replaces their status. Counts and real-run evidence are in `docs/superpowers/STATUS.md`. Alpaca live has never been exercised against the real service.

| id | status now | where and test |
|---|---|---|
| R-A 1, refused scale-out | FIXED | A scale-out that sold nothing is offered again, at most 3 orders; sells wait on any working buy of the symbol on a real venue. `crates/storage/tests/fix_pos.rs` (`scale_out`), `fix_r3_dsp.rs` (`other_runs_buy`, `entry_in_flight`). |
| R-A 2, restart gap | FIXED | Positions compared under the venue symbol. `crates/storage/tests/fix_w3_venue.rs`, `crates/brokers/tests/fix_w3_venue.rs`. |
| R-A 7, missing test | FIXED | `fix_pos.rs` (`growth`). |
| R-A 10 | FIXED | Warning break while the paper account allows shorts. `fix_w3_venue.rs`. |
| R-E 5 | FIXED | Docs say 100. |
| R-E 8 | FIXED | A symbol added later takes the connection's feed. `fix_mkt2.rs::a_symbol_added_later_takes_the_connections_feed`. |
| R-E 9 | FIXED, codes unverified | Halt and pause condition codes make a quote not executable; the code list needs checking against the real API. |
| R-E 10 | DONE | Documentation. |
| R-F F3 | FIXED for Groq | Reasoning control per model; probed models offered; a 400 naming the parameter drops it once. Other provider types rely on the retry. |
| R-F F4 | FIXED | Unverified connection gives no credential (probe window 5 minutes); a save that retargets a connection in use is refused 409. Proven on real Groq 2026-12-01. |
| R-F F7 | FIXED for fixture runs, subset rule for Market | `crates/storage/tests/fix_w5_evidence.rs`. |
| R-F F10 | FIXED | A pending attempt is capped at its reserved upper bound (never at zero); sweep every 60 s. Proven on real Groq 2026-12-01. |
| R-F F12 | DECISION | An abstained Market run still lets the News analyst comment and charges it; FIX3-NEWS made that deliberate. |
| R-F F13 | FIXED | Migration 0030. |
| R-F F14 | OPEN | Design written in the W3-MODELS report (store the parsed reply by attempt before settling); needs a migration and a contract change. |
| R-G 4 / R-H 2 | FIXED | `deskctl doctor` judges consistency; health `feed.kind` read from stored polls. |
| R-G 7 | DECISION | Paper proof still accepts a fixture run filled by the simulator. |
| R-G 11 | FIXED | Contract text. |
| R-H 4 | KEPT | "Entry submitted." is the reference's own string. |
| R-H 9 | FIXED | Desk labels come from the store's book. |
| R-H 12 | FIXED | Wording in `deploy/compose.live.yaml`. |
| R-H 13 | NOT A DEFECT | Checked; test added. |
| G5 | PROVEN | All nine profiles pass the metered test on the real model. |
| G6 | OPEN (minor) | `groq-reasoning-demo` is still seeded for the fixture provider row. |
| R-B 5 / R-D 12 (live), R-B 2, R-E a / R-G 1 | DECISION | Unchanged. |
| R-C 7 | WON'T FIX | Comments in frozen migrations. |
| R-A 11 | ACCEPTED | Whole fee history is read on purpose (a cursor lost corrections). |
| schema.sql | FIXED | Mirrors every migration through 0030; the check fails on a missing section. |

Found and fixed by the fourth invariants review and the independent review: a foreign open order is critical again on live (the paper relaxation had applied to live too); simulator determinism of supervisor rules that compared wall-clock stamps; unknown billing on HTTP 5xx and Groq 400 booked as zero (gateway, profile tests and the autonomous team path); agent exits refused unless the mandate is on Automatic execution; two entry states missing from the sell freeze; a streamed fill booked from unverified event fields; three weakened tests restored (`fix_alp.rs` user cancel, `30-safety.spec.ts` receipt after flatten, `team_questions.rs`).
