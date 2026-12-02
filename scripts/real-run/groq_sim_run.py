"""Full-team runs researched by REAL Groq, filled by the SIMULATOR (no broker involved).

Usage: scripts/real-run/groq_sim_run.py [runs]
Checks: every role profile passes the metered test on a NEW Groq connection, each run closes with a FINAL
receipt, every Groq attempt ends final, fills booked once, postings balance, no open critical break.
"""
import os, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
RUN = os.environ.get("REAL_RUN_DIR") or os.path.join(ROOT, ".stack-state", "real-run")
os.makedirs(RUN, exist_ok=True)
os.environ["REAL_RUN_DIR"] = RUN
STACK = os.path.join(HERE, "stack.sh")
MANDATE = "00000000-0000-4000-8000-000000000010"
runs = int(sys.argv[1]) if len(sys.argv) > 1 else 2
fails = []


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + (f": {detail}" if detail else ""), flush=True)
    if not ok:
        fails.append(name)


def sql(q):
    db = open(os.path.join(RUN, "db")).read().strip()
    return subprocess.run(["psql", "-X", "-At", "-h", "localhost", "-d", db, "-c", q], capture_output=True, text=True).stdout.strip()


subprocess.run([STACK, "up"], check=True)
import desk  # noqa: E402

print("setup", desk.sign_in())
subprocess.run([STACK, "worker-sim"], check=True)
subprocess.run([STACK, "research", "profile"], check=True)
time.sleep(5)

# The seeded fixture row can no longer be retargeted (409) while profiles use it.
gfix = [i for i in desk.call("GET", "/v1/providers")[1]["items"] if i["type"] == "Groq"][0]
s, r = desk.call("PUT", f"/v1/providers/{gfix['id']}", {"name": "Groq", "type": "Groq", "endpoint": "https://api.groq.com/openai/v1", "method": "vault", "ref": "vault:model/groq", "models": "groq-reasoning-demo,openai/gpt-oss-120b"})
check("retargeting the seeded Groq row is refused", s == 409, f"{s} {str(r)[:160]}")
s, g = desk.call("POST", "/v1/providers", {"name": "Groq real", "type": "Groq", "endpoint": "https://api.groq.com/openai/v1", "method": "vault", "ref": "vault:model/groq", "models": "openai/gpt-oss-120b"})
check("groq connection created", s == 201, f"{s} {str(g)[:200]}")
gid = g["id"]
desk.call("POST", f"/v1/providers/{gid}/probe", {})
me = {}
for _ in range(15):
    time.sleep(2)
    me = [i for i in desk.call("GET", "/v1/providers")[1]["items"] if i["id"] == gid][0]
    if me["verified"]:
        break
check("groq connection verified by a real probe", bool(me.get("verified")))
print("models offered after the probe:", len(str(me.get("models", "")).split(",")))

F = ("provider", "model", "reason", "output", "cap", "day", "timeout", "prompt", "fallback", "tools", "rounds", "retries", "context", "memory")
profile = lambda pid: [x for x in desk.call("GET", "/v1/model-profiles")[1]["items"] if x["profile_id"] == pid][0]  # noqa: E731
bad = []
for it in desk.call("GET", "/v1/model-profiles")[1]["items"]:
    pid, ok = it["profile_id"], False
    for _attempt in range(2):
        cur = profile(pid)
        src = cur["draft"] or cur["published"]
        body = {k: src[k] for k in F}
        body.update(provider=gid, model="openai/gpt-oss-120b", reason="low", timeout=60, fallback="")
        s, t = desk.call("POST", f"/v1/model-profiles/{pid}/test", body)
        if s >= 400:
            print("test refused", pid, s, str(t)[:200])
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
check("all role profiles passed the metered test on Groq", not bad, str(bad))

for n in range(runs):
    s, r = desk.call("POST", f"/v1/mandates/{MANDATE}/runs", {"fixture": "earnings-session", "variant": "full_team", "pace_mode": "instant"})
    rid, x, rc = r["run_id"], {}, {}
    for _ in range(150):
        time.sleep(2)
        x = desk.call("GET", f"/v1/runs/{rid}")[1]
        if x.get("status") != "Researching":
            break
    if x.get("status") == "Review ready":
        d = desk.call("GET", f"/v1/decisions/{x['decision_id']}")[1]
        p = d["proposal"]
        desk.call("POST", f"/v1/decisions/{d['decision_id']}/approve", {"proposal_digest": d["proposal_digest"], "account_id": p["account_id"], "environment": p["environment"], "expires_at": d["expires_at"]})
        for _ in range(90):
            time.sleep(2)
            x = desk.call("GET", f"/v1/runs/{rid}")[1]
            if x.get("status") in ("Closed", "Abstained", "Declined"):
                break
        for _ in range(60):
            s, rc = desk.call("GET", f"/v1/runs/{rid}/receipt?environment=paper")
            if s == 200 and rc.get("status") == "final":
                break
            time.sleep(3)
    rc = rc if isinstance(rc, dict) else {}
    print(r.get("display_id"), x.get("status"), x.get("reason"), {k: rc.get(k) for k in ("status", "net_contribution", "llm_total", "unique_executions")})
    check(f"run {n + 1} closed with a final receipt", x.get("status") == "Closed" and rc.get("status") == "final")
    print("  usage:", sql(f"select string_agg(provider_type||' '||finality||coalesce(' '||cost_basis,'')||' x'||n, '; ') from (select provider_type, finality, cost_basis, count(*) n from desk.usage_attempt where run_id='{rid}' group by 1,2,3) q"))

check("no attempt left pending or in flight", sql("select count(*) from desk.usage_attempt where finality in ('pending','in_flight')") == "0", sql("select string_agg(finality,',') from desk.usage_attempt where finality in ('pending','in_flight')"))
check("each fill booked once", sql("select count(*)-count(distinct source_key) from desk.journal_transaction") == "0")
check("postings balance", sql("select count(*) from (select journal_id from desk.posting group by journal_id,currency having sum(amount)<>0) x") == "0")
check("no open critical break", sql("select count(*) from desk.reconciliation_break where status='open' and severity='critical'") == "0")
errs = sum(1 for line in open(os.path.join(RUN, "api.log")) if "ERROR" in line)
check("no API errors", errs == 0, str(errs))
subprocess.run([STACK, "stop"])
print("database kept for inspection:", open(os.path.join(RUN, "db")).read().strip())
print("RESULT:", "PASS" if not fails else "FAIL " + "; ".join(fails))
sys.exit(1 if fails else 0)
