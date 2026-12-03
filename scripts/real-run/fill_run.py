"""One fixture run on REAL Alpaca paper with Groq (or REAL_RUN_MODEL=anthropic: Claude) research, with the evidence the sign-off needs.

Usage (market must be open; skip the first minutes after 09:30 ET):
    scripts/real-run/fill_run.py [stream|instant] [minutes]
    scripts/real-run/fill_run.py dry        (market closed: submit, see the order accepted at Alpaca, cancel)
REAL_RUN_EVIDENCE=1 (or REAL_RUN_DB=<name>) runs on the durable evidence database instead of a throwaway one;
stack.sh reads it from the environment. Checks on intents are scoped to this run, so earlier runs there never fail it.
Paper only. DESK_LIVE_TRADING is never set. Alpaca live has never been exercised against the real service.
"""
import json, os, subprocess, sys, time, traceback
from decimal import Decimal as D

HERE = os.path.dirname(os.path.abspath(__file__))
STACK = os.path.join(HERE, "stack.sh")
ACCT, MANDATE = "00000000-0000-4000-8000-000000000002", "00000000-0000-4000-8000-000000000010"
TERMINAL = ("Closed", "Declined", "Abstained")  # contracts/schemas/defs.v1.json run status; anything else may still trade
KEEP = os.environ.get("REAL_RUN_KEEP") == "1"
RUN = ""
fails = []
started = False  # the stack is up: teardown has something to stop


# --- pure decisions (unit-tested in services/research-worker/tests/test_harness_a.py) ---
def may_stop(keep, positions, open_orders):
    """Stop the stack only when nobody asked to keep it and Alpaca holds nothing: the desk is the only supervisor."""
    return not keep and not positions and not open_orders


def may_start(runs, flat):
    """(ok, why): the crew's run may start only on a flat account with every earlier run terminal."""
    if not flat:
        return False, "alpaca is not flat"
    busy = [f"{r.get('display_id') or r.get('run_id')}:{r.get('status')}" for r in runs if r.get("status") not in TERMINAL]
    return (not busy, "runs not terminal: " + ", ".join(busy) if busy else "")


def to_decline(runs):
    return [r["decision_id"] for r in runs if r.get("status") == "Review ready" and r.get("decision_id")]


def team_ran(invocations):
    """The team's desk head meters as coordinator:<frame id>:<turn>; the fixed graph as coordinator:plan:<round>."""
    return any(i.startswith("coordinator:") and i.split(":")[1:2] != ["plan"] for i in invocations)


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + (f": {detail}" if detail else ""))
    if not ok:
        fails.append(name)


def sql(q):
    db = open(os.path.join(RUN, "db")).read().strip()
    out = subprocess.run(["psql", "-X", "-At", "-h", "localhost", "-d", db, "-c", q], capture_output=True, text=True)
    return out.stdout.strip()


def teardown(reason):
    """Every exit once the stack is up. Never stops a desk that still has exposure at Alpaca to supervise."""
    import alpaca

    print("teardown:", reason)
    code = 1 if fails or reason != "done" else 0
    if started:
        try:
            pos, orders = alpaca.get("positions"), alpaca.get("orders", status="open")
        except Exception as e:  # unreadable means unknown exposure: fail closed, keep the desk up
            pos, orders = [f"alpaca unreadable: {e}"], []
        if KEEP:
            print("stack kept up (REAL_RUN_KEEP=1), stop it with: scripts/real-run/stack.sh stop")
        elif may_stop(KEEP, pos, orders):
            subprocess.run([STACK, "stop"])
        else:
            code = 1
            print(f"EXPOSURE REMAINS at Alpaca paper ({len(pos)} positions, {len(orders)} open orders): the desk is left up to supervise it.")
            print("Flatten it in the desk (Positions, Flatten) or at Alpaca, then stop with: scripts/real-run/stack.sh stop")
        if os.path.exists(os.path.join(RUN, "db")):
            print("database kept for inspection:", open(os.path.join(RUN, "db")).read().strip())
    print("RESULT:", "PASS" if code == 0 else "FAIL " + "; ".join(fails or [reason]))
    sys.exit(code)


def main():
    global RUN, started
    sys.path.insert(0, HERE)
    import alpaca

    RUN = os.environ.get("REAL_RUN_DIR") or os.path.join(alpaca.ROOT, ".stack-state", "real-run")
    os.makedirs(RUN, exist_ok=True)
    os.environ["REAL_RUN_DIR"] = RUN
    pace = sys.argv[1] if len(sys.argv) > 1 else "stream"
    dry = pace == "dry"
    if dry:
        pace = "instant"
    minutes = int(sys.argv[2]) if len(sys.argv) > 2 else 25

    clock = alpaca.get("clock")
    print("clock", {k: clock[k] for k in ("is_open", "next_open")})
    if not clock["is_open"] and not dry:
        sys.exit("market is closed: nothing can fill (use `dry` for the after-hours submit and cancel)")
    if clock["is_open"] and dry:
        sys.exit("market is open: `dry` is the after-hours check; run stream or instant")
    check("alpaca flat before", not alpaca.get("positions") and not alpaca.get("orders", status="open"))
    if fails:  # never put a desk wired to the real venue on an account that already has exposure
        teardown("alpaca is not flat before the run")
    cash0 = D(alpaca.get("account")["cash"])
    # The fixture proposal buys at a 50.05 limit with its stop at 49.50: the ask must be at or under the limit
    # (the buy is marketable) and the bid well above the stop (the stop does not fire at once).
    pick = ("SLB", None, None, None) if dry else alpaca.pick_symbol(lo="49.70", hi="50.05")
    if not pick:
        sys.exit("no ticker with an ask in (49.70, 50.05] right now: try again in a few minutes")
    sym = pick[0]
    print("ticker", sym, "bid", pick[1], "ask", pick[2], "day volume", pick[3])
    open(os.path.join(RUN, "symbol_map"), "w").write(json.dumps({"SYN:KITE": sym}))

    started = True  # set first: a failed `up` may still leave the API running
    subprocess.run([STACK, "up"], check=True)
    import desk  # noqa: E402  (reads base_url written by `up`)

    print("setup", desk.sign_in())
    conns = desk.call("GET", "/v1/connections")[1]["items"]
    al = [i for i in conns if i["broker"] == "alpaca" and i["environment"] == "paper"][0]["connection_id"]
    desk.call("PUT", f"/v1/connections/{al}", {"environment": "Paper", "alias": "Paper account", "ref": "vault:broker/alpaca", "endpoint": "https://paper-api.alpaca.markets"})
    subprocess.run([STACK, "worker", "fg"], capture_output=True, timeout=120)  # first read, then exits or idles
    s, t = desk.call("POST", f"/v1/connections/{al}/test", {})
    check("connection test after worker read", isinstance(t, dict) and t.get("ok") is True, str(s))
    s, r = desk.call("POST", f"/v1/connections/{al}/activate", {"reason": "Trade the paper account at Alpaca."})
    check("routing is alpaca_paper", isinstance(r, dict) and r.get("gateway") == "alpaca_paper", str(s))
    subprocess.run([STACK, "worker", "bg"], check=True)
    subprocess.run([STACK, "research", "profile"], check=True)
    time.sleep(5)

    # A NEW connection: changing the seeded fixture row's endpoint or credential is refused (409) while profiles use it.
    # REAL_RUN_MODEL=anthropic researches with Claude Sonnet 5.5 (key: deploy/secrets/model_anthropic); default Groq.
    PTYPE, ENDPOINT, MODEL = {
        "groq": ("Groq", "https://api.groq.com/openai/v1", "openai/gpt-oss-120b"),
        "anthropic": ("Anthropic", "https://api.anthropic.com", "claude-sonnet-5-5"),
    }[os.environ.get("REAL_RUN_MODEL", "groq")]
    s, g = desk.call("POST", "/v1/providers", {"name": f"{PTYPE} real", "type": PTYPE, "endpoint": ENDPOINT, "method": "vault", "ref": f"vault:model/{PTYPE.lower()}", "models": MODEL})
    check(f"{PTYPE} connection created", s == 201, f"{s} {str(g)[:200]}")
    gid = g["id"]
    desk.call("POST", f"/v1/providers/{gid}/probe", {})
    verified = False
    for _ in range(15):
        time.sleep(2)
        verified = any(i["id"] == gid and i["verified"] for i in desk.call("GET", "/v1/providers")[1]["items"])
        if verified:
            break
    check(f"{PTYPE} connection verified by a real probe", verified)
    F = ("provider", "model", "reason", "output", "cap", "day", "timeout", "prompt", "fallback", "tools", "rounds", "retries", "context", "memory")
    profile = lambda pid: [x for x in desk.call("GET", "/v1/model-profiles")[1]["items"] if x["profile_id"] == pid][0]  # noqa: E731
    bad = []
    for it in desk.call("GET", "/v1/model-profiles")[1]["items"]:
        pid, ok = it["profile_id"], False
        for _attempt in range(2):
            cur = profile(pid)
            src = cur["draft"] or cur["published"]
            body = {k: src[k] for k in F}
            body.update(provider=gid, model=MODEL, reason="low", timeout=60, fallback="")
            desk.call("POST", f"/v1/model-profiles/{pid}/test", body)
            for _ in range(12):
                time.sleep(2)
                cur = profile(pid)
                if cur["draft_tested"]:
                    ok = True
                    break
            if ok:
                desk.call("POST", f"/v1/model-profiles/{pid}/publish", {"draft_digest": cur["draft"]["digest"]})
                break
        else:
            bad.append(pid)
    check(f"all role profiles on {PTYPE}", not bad, str(bad))

    # The seed run (migrate --seed) sits on a desk wired to the real venue: wait until every run is terminal,
    # declining any that waits for review, or it may trade beside the crew's run.
    for _ in range(60):
        items = desk.call("GET", f"/v1/accounts/{ACCT}/runs")[1]["items"]
        for did in to_decline(items):
            desk.call("POST", f"/v1/decisions/{did}/decline", {"reason": "superseded"})
        if may_start(items, True)[0]:
            break
        time.sleep(2)
    # REAL_RUN_AUTHORITY=auto_paper: the paper mandate runs with Automatic execution, so nobody approves anything.
    AUTO = os.environ.get("REAL_RUN_AUTHORITY") == "auto_paper"
    if AUTO:
        m = desk.call("GET", f"/v1/mandates/{MANDATE}")[1]
        keep = ("name", "capital", "planned_loss", "stress_limit", "daily_loss", "daily_model_budget", "strategy", "policy")
        body = {**{k: m[k] for k in keep if k in m}, "authority": "auto_paper", "reason": "Unattended team test."}
        s, dm = desk.call("PATCH", f"/v1/mandates/{MANDATE}", body, {"If-Match": f'"{m["revision"]}"'})
        check("mandate draft with automatic execution", s == 200, f"{s} {str(dm)[:300]}")
        s, am = desk.call("POST", f"/v1/mandates/{MANDATE}/activate", {"policy_digest": dm["policy_digest"]}, {"If-Match": f'"{dm["revision"]}"'})
        check("mandate active with automatic execution", s == 200 and am.get("authority") == "auto_paper", f"{s} {str(am)[:300]}")
    items = desk.call("GET", f"/v1/accounts/{ACCT}/runs")[1]["items"]
    ok, why = may_start(items, not alpaca.get("positions") and not alpaca.get("orders", status="open"))
    check("every earlier run terminal and alpaca flat before the crew's run", ok, why)
    if not ok:
        teardown(why)
    # Only now (seed runs declined, start gate passed): a person approving the seed run in the UI
    # traded beside the crew twice (runs 11 and 14).
    if KEEP:  # a second one-use setup link for a person's browser; the script used the first
        import hashlib, secrets
        tok = secrets.token_urlsafe(32)
        sql(f"INSERT INTO desk.setup_token (token_sha256, tenant_id, user_id, expires_at) SELECT '{hashlib.sha256(tok.encode()).hexdigest()}', tenant_id, user_id, now() + interval '2 hours' FROM desk.setup_token LIMIT 1")
        open(os.path.join(RUN, "ui_link"), "w").write(f"{desk.BASE}/setup?token={tok}\n")
        print("UI link (one use) in", os.path.join(RUN, "ui_link"), flush=True)
    s, r = desk.call("POST", f"/v1/mandates/{MANDATE}/runs", {"fixture": "earnings-session", "variant": "full_team", "pace_mode": pace})
    rid = r["run_id"]
    print("run", r.get("display_id"), "pace", pace)
    x = {}
    for _ in range(150):
        time.sleep(2)
        x = desk.call("GET", f"/v1/runs/{rid}")[1]
        if x.get("status") not in ("Researching",) + (("Review ready",) if AUTO else ()):  # auto runs pass through review on their own
            break
    if AUTO:  # nobody approves: the run must go past research on its own, never wait for review
        passed = x.get("status") not in ("Researching", "Review ready", "Abstained", "Failed") and x.get("decision_id")
        check("research went on to execution with no approval", bool(passed), f"{x.get('status')} {x.get('reason')}")
    else:
        passed = x.get("status") == "Review ready"
        check("research reached Review ready", passed, f"{x.get('status')} {x.get('reason')}")
    inv = sql(f"select logical_invocation from desk.usage_attempt where run_id='{rid}'").splitlines()
    check("the autonomous team ran (desk head turns metered), not the fixed graph", team_ran(inv), f"{len(inv)} attempts")
    if not passed:
        teardown("research did not pass")
    d = desk.call("GET", f"/v1/decisions/{x['decision_id']}")[1]
    p = d["proposal"]
    print("proposal", {k: p.get(k) for k in ("symbol", "quantity", "limit_price", "stop_trigger")})
    if not AUTO:
      s, a = desk.call("POST", f"/v1/decisions/{d['decision_id']}/approve", {"proposal_digest": d["proposal_digest"], "account_id": p["account_id"], "environment": p["environment"], "expires_at": d["expires_at"]})
      print("approve", s)
    if not dry and pick[1] is not None and p.get("stop_trigger"):
        check("bid is above the proposal's stop", pick[1] > D(str(p["stop_trigger"])), f"bid {pick[1]} stop {p['stop_trigger']}")
    if dry:
        live = []
        for _ in range(20):
            time.sleep(2)
            live = alpaca.get("orders", status="open")
            if live:
                break
        print("alpaca open orders", [{k: o.get(k) for k in ("symbol", "side", "type", "qty", "limit_price", "status")} for o in live])
        check("the entry is accepted at Alpaca with the desk's client id", len(live) == 1 and live[0]["side"] == "buy" and live[0]["client_order_id"].startswith("desk-"))
        check("no sell was sent beside the working entry", all(o["side"] == "buy" for o in live))
        s, r = desk.call("POST", f"/v1/accounts/{ACCT}/orders/cancel-working", {"reason": "After-hours validation: cancel before the open."})
        check("cancel-working accepted", s == 202, str(s))
        for _ in range(20):
            time.sleep(2)
            if not alpaca.get("orders", status="open"):
                break
        time.sleep(25)  # one reconcile pass
        check("alpaca flat after", not alpaca.get("positions") and not alpaca.get("orders", status="open"))
        check("desk entry canceled", sql(f"select string_agg(kind||':'||state, ' ' order by created_at) from desk.order_intent where run_id='{rid}'") == "entry:canceled", sql(f"select string_agg(kind||':'||state, ' ' order by created_at) from desk.order_intent where run_id='{rid}'"))
        check("nothing reserved", sql("select reserved_usd from desk.account where environment='paper'") in ("0", "0.00", "0.00000000"), sql("select reserved_usd from desk.account where environment='paper'"))
        check("no open critical break", sql("select count(*) from desk.reconciliation_break where status='open' and severity='critical'") == "0", sql("select string_agg(kind,',') from desk.reconciliation_break where status='open' and severity='critical'"))
        print("open warnings:", sql("select coalesce(string_agg(kind||' '||left(details::text,90),'; '),'none') from desk.reconciliation_break where status='open' and severity<>'critical'"))
        check("no API errors", sum(1 for line in open(os.path.join(RUN, "api.log")) if "ERROR" in line) == 0)
        teardown("done")

    # Timeline: every change in the desk's intents and Alpaca's orders, until the run ends or time is up.
    seen, t0 = None, time.time()
    sell_while_entry_open = partial = stop_rested_full = False
    fill_seen: dict = {}
    entry_qty = D(str(p.get("quantity") or 0))
    while time.time() - t0 < minutes * 60:
        time.sleep(3)
        orders = alpaca.get("orders", status="all", limit=50, direction="desc", after=clock["timestamp"])
        view = sorted((o["side"], o["type"], o["qty"], o["filled_qty"], o["status"]) for o in orders)
        buys_open = [o for o in orders if o["side"] == "buy" and o["status"] in ("new", "accepted", "partially_filled", "pending_new")]
        sells_open = [o for o in orders if o["side"] == "sell" and o["status"] in ("new", "accepted", "pending_new", "held")]
        if buys_open and sells_open:
            sell_while_entry_open = True
        if any(o["status"] == "partially_filled" or (o["side"] == "buy" and D("0") < D(o["filled_qty"]) < D(o["qty"])) for o in orders):
            partial = True
        held = sum(D(o["filled_qty"]) for o in orders if o["side"] == "buy") - sum(D(o["filled_qty"]) for o in orders if o["side"] == "sell")
        if not buys_open and held > 0 and any(o["type"] in ("stop", "stop_limit") and D(o["qty"]) == held for o in sells_open):
            stop_rested_full = True
        for o in orders:  # fill latency: Alpaca's fill time to the desk booking it
            if D(o["filled_qty"]) > 0 and o["id"] not in fill_seen and o.get("filled_at"):
                booked = sql(f"select count(*) from desk.execution e join desk.order_intent i using (intent_id) where i.broker_order_id='{o['id']}'")
                if booked not in ("", "0"):
                    fill_seen[o["id"]] = time.time()
                    print(f"  fill of {o['side']} {o['filled_qty']} booked by the desk; alpaca filled_at {o['filled_at']}, seen booked at {time.strftime('%H:%M:%S', time.gmtime())}Z")
        if view != seen:
            seen = view
            print(f"t+{int(time.time() - t0):>4}s alpaca", view, "| desk", sql(f"select string_agg(kind||':'||state||':'||quantity, ' ' order by created_at) from desk.order_intent where run_id='{rid}'"))
        x = desk.call("GET", f"/v1/runs/{rid}")[1]
        if x.get("status") in ("Closed", "Abstained", "Declined"):
            break
    print("run ended as", x.get("status"), x.get("reason"), "| partial fill occurred:", partial)
    if x.get("status") not in ("Closed", "Abstained", "Declined"):
        print("time is up: flattening through the desk")
        desk.call("POST", f"/v1/accounts/{ACCT}/orders/cancel-working", {"reason": "Validation run time is up."})
        pv = desk.call("POST", f"/v1/accounts/{ACCT}/flatten/preview", {})[1]
        check("flatten preview has a plan", isinstance(pv, dict) and bool(pv.get("plan_digest")), str(pv)[:300])
        if isinstance(pv, dict) and pv.get("plan_digest"):
            print("flatten", desk.call("POST", f"/v1/accounts/{ACCT}/flatten", {"plan_digest": pv["plan_digest"], "reason": "Validation run time is up."})[0])
        time.sleep(45)
        x = desk.call("GET", f"/v1/runs/{rid}")[1]

    rc = {}
    for _ in range(60):
        s, rc = desk.call("GET", f"/v1/runs/{rid}/receipt?environment=paper")
        if s == 200 and rc.get("status") == "final":
            break
        time.sleep(3)
    print("receipt", {k: rc.get(k) for k in ("status", "net_contribution", "gross_realized", "llm_total", "broker_fees", "unique_executions", "open_quantity", "execution_source")} if isinstance(rc, dict) else rc)
    time.sleep(25)  # one more reconcile pass

    check("run Closed", x.get("status") == "Closed", str(x.get("status")))
    check("receipt final", isinstance(rc, dict) and rc.get("status") == "final")
    check("no sell sent while the entry was open", not sell_while_entry_open)
    if pace == "stream":
        check("a stop for every held share rested at Alpaca after the entry ended", stop_rested_full)
    rej = sql(f"select count(*) from desk.order_intent where state='rejected' and run_id='{rid}'")
    check("no rejected intent (wash trade or other)", rej == "0", sql(f"select kind||' '||client_order_id from desk.order_intent where state='rejected' and run_id='{rid}' limit 3"))
    check("no dispatch attempt refused as a wash trade", sql(f"select count(*) from desk.dispatch_attempt d join desk.order_intent i using (tenant_id, account_id, environment, intent_id) where i.run_id='{rid}' and coalesce(d.outcome,'')||' '||coalesce(d.native_status,'') ilike '%wash%'") == "0")
    check("each fill booked once", sql("select count(*)-count(distinct source_key) from desk.journal_transaction") == "0")
    check("postings balance", sql("select count(*) from (select journal_id from desk.posting group by journal_id,currency having sum(amount)<>0) x") == "0")
    check("no open critical break", sql("select count(*) from desk.reconciliation_break where status='open' and severity='critical'") == "0", sql("select string_agg(kind,',') from desk.reconciliation_break where status='open' and severity='critical'"))
    print("open warnings (expected: the paper account allows shorts):", sql("select coalesce(string_agg(kind||' '||left(details::text,90),'; '),'none') from desk.reconciliation_break where status='open' and severity<>'critical'"))
    check("alpaca flat after", not alpaca.get("positions") and not alpaca.get("orders", status="open"))
    cash1 = D(alpaca.get("account")["cash"])
    gross = D(str(rc.get("gross_realized") or "0")) if isinstance(rc, dict) else D(0)
    fees = D(str(rc.get("broker_fees") or "0")) if isinstance(rc, dict) else D(0)
    check("alpaca cash delta equals desk gross less fees (within a cent)", abs((cash1 - cash0) - (gross - fees)) < D("0.01"), f"alpaca {cash1 - cash0} desk {gross - fees}")
    print("model usage", sql(f"select provider_type||' '||finality||' x'||count(*)||' ids='||count(provider_request_id) from desk.usage_attempt where run_id='{rid}' group by provider_type, finality"))
    errs = sum(1 for line in open(os.path.join(RUN, "api.log")) if "ERROR" in line)
    check("no API errors", errs == 0, str(errs))
    if KEEP:
        print("UI:", desk.BASE)
    teardown("done")


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except BaseException:
        traceback.print_exc()
        teardown("crashed")
