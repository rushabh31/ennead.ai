#!/usr/bin/env python3
"""Checks the contracts, their test vectors and the files derived from them.

Needs Python 3.13 with `jsonschema` (>=4.18, brings `referencing`) and `PyYAML`.
Prints "contracts ok" or the failures, exiting non-zero.
"""

import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

import yaml
from jsonschema import Draft202012Validator
from referencing import Registry, Resource
from referencing.jsonschema import DRAFT202012

ROOT = Path(__file__).resolve().parents[2]
CONTRACTS = ROOT / "contracts"
failures: list[str] = []


def check(ok: bool, message: str) -> None:
    if not ok:
        failures.append(message)


def load(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def canonical_digest(value) -> str:
    text = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(text.encode()).hexdigest()


schemas = {p.name: load(p) for p in sorted((CONTRACTS / "schemas").glob("*.json"))}
registry = Registry().with_resources([(s["$id"], Resource.from_contents(s)) for s in schemas.values()])


def validate(schema: str, instance, label: str) -> None:
    validator = Draft202012Validator(schemas[schema], registry=registry)
    for error in validator.iter_errors(instance):
        check(False, f"{label} vs {schema} at /{'/'.join(map(str, error.path))}: {error.message[:200]}")


for name, schema in schemas.items():
    try:
        Draft202012Validator.check_schema(schema)
    except Exception as exc:  # noqa: BLE001 - report every broken schema
        check(False, f"{name} is not a valid schema: {exc}")

vectors = {p.name: load(p) for p in sorted((CONTRACTS / "test-vectors").glob("*.json"))}
load(CONTRACTS / "examples" / "fresh-install.json")
for path in [*sorted((CONTRACTS / "openapi").glob("*.yaml")),
             *sorted((CONTRACTS / "asyncapi").glob("*.yaml"))]:
    check(isinstance(yaml.safe_load(path.read_text(encoding="utf-8")), dict), f"{path.name}: not YAML")

# Instances of OpenAPI schemas (examples/fix-wave.json). Documents get a base URI so that their
# relative references to ../schemas/*.json resolve.
BASE = "https://desk.local/contracts/"
documents = [
    (f"{BASE}openapi/{p.name}",
     Resource.from_contents(yaml.safe_load(p.read_text(encoding="utf-8")), default_specification=DRAFT202012))
    for p in sorted((CONTRACTS / "openapi").glob("*.yaml"))
]
api_registry = registry.with_resources(documents)
for example in load(CONTRACTS / "examples" / "fix-wave.json")["examples"]:
    try:
        validator = Draft202012Validator({"$ref": BASE + example["schema"]}, registry=api_registry)
        errors = [f"/{'/'.join(map(str, e.path))}: {e.message[:200]}" for e in validator.iter_errors(example["instance"])]
    except Exception as exc:  # noqa: BLE001 - an unresolvable pointer is a failure too
        failures.append(f"{example['name']}: {type(exc).__name__}: {str(exc)[:200]}")
        continue
    if example.get("valid", True):
        check(not errors, f"{example['name']} is invalid: {errors[:3]}")
    else:
        check(bool(errors), f"{example['name']} must be rejected")

earnings = vectors["earnings-session.json"]
outputs = {k: v for k, v in earnings["fixture_provider_outputs"].items() if not k.startswith("$")}
check(len(outputs) == 9, "expected nine fixture provider outputs")
for role, entry in outputs.items():
    validate("role-outputs.v1.json", {
        "schema_version": 1, "role": role, "run_id": "00000000-0000-4000-8000-000000001042",
        "logical_invocation": f"{role}:node:1", "summary": entry["summary"],
        "display": entry["display"], "output": entry["output"],
    }, f"fixture_provider_outputs.{role}")

validate("event-envelope.v1.json", schemas["event-envelope.v1.json"]["examples"][0], "event example")
proposal_case = vectors["numeric.json"]["canonical_digest"]["proposal_case"]
validate("proposal.v1.json", proposal_case["input"], "proposal case")
check(canonical_digest(proposal_case["input"]) == proposal_case["digest"], "proposal case digest")
for case in vectors["numeric.json"]["canonical_digest"]["cases"]:
    check(canonical_digest(case["input"]) == case["digest"], f"digest case {case['canonical']}")

# Derived fixtures.
session_path = ROOT / "fixtures" / "earnings-session" / "session.json"
check(session_path.read_bytes() == (CONTRACTS / "test-vectors" / "earnings-session.json").read_bytes(),
      "fixtures/earnings-session/session.json differs from the test vector")
wide = load(ROOT / "fixtures" / "wide-spread-session" / "session.json")
check(wide == {**earnings, **vectors["wide-spread-session.json"]["overrides"]},
      "wide-spread session differs from earnings + overrides")
validate("fixture-session.v1.json", earnings, "earnings session")
validate("fixture-session.v1.json", wide, "wide-spread session")

# Ennead_8 Target 2 fixture (A-data-contracts.md §5.4.1): earnings-session-t2 = earnings + overrides. The
# session is built from the vector and checked here whether or not fixtures/earnings-session-t2 exists yet
# (slice A3 adds the file); once it exists it must equal that build.
T2_OVERRIDE_KEYS = {"session_id", "fixture", "pairs", "exit_policy", "gateway_tape_templates",
                    "expected_snapshot_at_cutoff", "fixture_provider_outputs", "role_trace_info",
                    "expected_tape", "expected_receipt"}
t2_vector = vectors["earnings-session-t2.json"]
t2_overrides = t2_vector["overrides"]
check(set(t2_overrides) == T2_OVERRIDE_KEYS, f"earnings-session-t2 override keys: {sorted(t2_overrides)}")
check(t2_vector["override_keys"] == sorted(t2_overrides), "earnings-session-t2: override_keys")
t2_session = {**earnings, **t2_overrides}
validate("fixture-session.v1.json", t2_session, "earnings-session-t2 session")
check(t2_session["fixture"] == "earnings-session-t2", "earnings-session-t2: fixture id")
for key in ("bars", "quotes_at_decision", "evidence", "fill_schedule", "sizing_inputs", "candidate_copy"):
    check(t2_session[key] == earnings[key], f"earnings-session-t2: {key} differs from earnings")
strip = lambda d, *ks: {k: v for k, v in d.items() if k not in ks}  # noqa: E731
check(strip(t2_session["expected_receipt"], "strategy_version", "$comment")
      == strip(earnings["expected_receipt"], "strategy_version", "$comment"),
      "earnings-session-t2: expected_receipt differs from earnings beyond strategy_version")
check(t2_session["expected_receipt"]["strategy_version"] == "event-continuation@5",
      "earnings-session-t2: receipt strategy_version")
check(strip(t2_session["exit_policy"], "final_target") == earnings["exit_policy"]
      and t2_session["exit_policy"].get("final_target") == {"trigger_close_gte": "51.10"},
      "earnings-session-t2: exit_policy must be earnings + final_target 51.10")
check([strip(r, "strategy_version") for r in t2_session["pairs"]["rows"]]
      == [strip(r, "strategy_version") for r in earnings["pairs"]["rows"]],
      "earnings-session-t2: pair numbers must equal earnings")
def uncommented(value):
    if isinstance(value, dict):
        return {k: uncommented(v) for k, v in value.items() if not k.startswith("$")}
    if isinstance(value, list):
        return [uncommented(v) for v in value]
    return value


t2_copy = json.dumps(uncommented({k: t2_session[k] for k in T2_OVERRIDE_KEYS}), ensure_ascii=False)
check("event-continuation@3" not in t2_copy and "continuation v3" not in t2_copy,
      "earnings-session-t2: copy must say v5 / @5 throughout")
check(t2_vector["expected"]["receipt"] == t2_session["expected_receipt"], "earnings-session-t2: expected.receipt")
t2_path = ROOT / "fixtures" / "earnings-session-t2" / "session.json"
if t2_path.exists():
    check(load(t2_path) == t2_session, "fixtures/earnings-session-t2/session.json differs from earnings + overrides")
fixture_sessions = {"earnings-session": earnings, "wide-spread-session": wide}
if t2_path.exists():
    fixture_sessions["earnings-session-t2"] = t2_session

appendix = ROOT / "docs" / "requirements" / "appendix"
for name in ("fixture.json", "check_receipt.py"):
    check((ROOT / "fixtures" / "earnings-session" / name).read_bytes() == (appendix / name).read_bytes(),
          f"fixtures/earnings-session/{name} differs from the appendix")
fixture = load(appendix / "fixture.json")
for key, value in fixture["expected_receipt"].items():
    check(earnings["expected_receipt"].get(key) == value,
          f"expected_receipt.{key} differs from the appendix fixture")
run = subprocess.run(
    [sys.executable, "-I", str(ROOT / "fixtures" / "earnings-session" / "check_receipt.py"),
     str(ROOT / "fixtures" / "earnings-session" / "fixture.json")],
    capture_output=True, text=True, check=False,
)
check(run.returncode == 0, f"check_receipt.py failed: {run.stderr or run.stdout}")

# Strategy releases.
# Three fixture manifests, or four once event-continuation@5 lands (slice A3). A fixture run sees exactly the
# versions its session's pairs name (A §5.4.1), so each fixture names exactly three versions, each with exactly
# one manifest, and no two of them share a label.
manifests = sorted((ROOT / "strategies").glob("*/manifest.json"))
check(len(manifests) in (3, 4), f"expected three or four fixture strategy manifests, found {len(manifests)}")
by_version: dict[str, list[dict]] = {}
for path in manifests:
    manifest = load(path)
    by_version.setdefault(manifest["strategy_version_id"], []).append(manifest)
    validate("strategy-manifest.v1.json", manifest, str(path.relative_to(ROOT)))
    unsigned = {k: v for k, v in manifest.items() if k not in ("content_digest", "signature")}
    check(canonical_digest(unsigned) == manifest["content_digest"], f"{path}: content_digest")
    # model.json rows equal that version's pair rows in every fixture that names it.
    naming = [s for s in fixture_sessions.values()
              if any(r["strategy_version"] == manifest["strategy_version_id"] for r in s["pairs"]["rows"])]
    if manifest["strategy_version_id"] == "event-continuation@5" and not naming:
        naming = [t2_session]  # the t2 fixture file has not landed yet
    check(bool(naming), f"{path}: no fixture names {manifest['strategy_version_id']}")
    model_rows = load(path.parent / "model.json")["rows"]
    for session in naming:
        rows = [r for r in session["pairs"]["rows"] if r["strategy_version"] == manifest["strategy_version_id"]]
        check(model_rows == rows, f"{path.parent.name}/model.json rows vs {session['fixture']}")
for name, session in fixture_sessions.items():
    versions = sorted({r["strategy_version"] for r in session["pairs"]["rows"]})
    check(len(versions) == 3, f"{name}: names {len(versions)} strategy versions, expected 3")
    for version in versions:
        check(len(by_version.get(version, [])) == 1, f"{name}: {version} needs exactly one fixture manifest")
    labels = [by_version[v][0]["name"] for v in versions if len(by_version.get(v, [])) == 1]
    check(len(labels) == len(set(labels)), f"{name}: two versions share a label")
# Market-only research versions (strategies/market/*): schema and digest only. They have no
# fixture pair rows, and they never run on fixtures.
market_manifests = sorted((ROOT / "strategies" / "market").glob("*/manifest.json"))
for path in market_manifests:
    manifest = load(path)
    validate("strategy-manifest.v1.json", manifest, str(path.relative_to(ROOT)))
    unsigned = {k: v for k, v in manifest.items() if k not in ("content_digest", "signature")}
    check(canonical_digest(unsigned) == manifest["content_digest"], f"{path}: content_digest")
    check(manifest.get("run_sources") == ["market"], f"{path}: run_sources must be [market]")

# Agent Room projection (test-vectors/room.json): shapes match the OpenAPI components and the
# numbers re-derive from the earnings fixture.
def api_validate(pointer: str, instance, label: str) -> None:
    validator = Draft202012Validator({"$ref": f"{BASE}openapi/desk-api.v1.yaml#/components/schemas/{pointer}"},
                                     registry=api_registry)
    for error in validator.iter_errors(instance):
        check(False, f"{label} vs {pointer} at /{'/'.join(map(str, error.path))}: {error.message[:200]}")


from decimal import Decimal, ROUND_HALF_EVEN  # noqa: E402 - kept next to its only use


def money(value: Decimal) -> str:
    return str(value.quantize(Decimal("0.01"), ROUND_HALF_EVEN))


room = vectors["room.json"]
closes = {row[0]: Decimal(row[4]) for row in earnings["bars"]["rows"]}
session_open = Decimal(earnings["bars"]["rows"][0][1])
fee = Decimal(earnings["fill_schedule"]["fee_per_execution"])
fills_by_bar: dict[int, list[tuple[int, Decimal]]] = {}
for entry in earnings["expected_tape"]:
    if entry[2] in ("Buy", "Sell"):
        fills_by_bar.setdefault(entry[0], []).append((entry[5], Decimal(entry[6])))
role_cost = {r["key"]: Decimal(r["cost"]) for r in earnings["roles"]}
role_bar = {k: v["display"]["bar"] for k, v in outputs.items()}
pnl, spend, cash, held, seen = [], [], Decimal(0), 0, 0
for bar in range(24):
    for qty, price in fills_by_bar.get(bar, []):
        cash -= qty * price + fee
        held += qty
        seen += 1
    pnl.append(None if not seen else money(cash + held * closes[bar]))
    spend.append(money(sum((c for k, c in role_cost.items() if role_bar[k] <= bar), Decimal(0))))
check(pnl[23] == earnings["expected_receipt"]["broker_cash_change"], "room: final market P&L != broker cash change")
check(spend[23] == earnings["expected_receipt"]["llm_direct"], "room: final spend != llm_direct")
for snap in room["snapshots"]:
    bar, label = snap["bar"], f"room.json bar {snap['bar']}"
    check(snap["status"] == earnings["status_by_bar"][max(k for k in earnings["status_by_bar"] if int(k) <= bar)],
          f"{label}: status")
    change = closes[bar] - session_open
    check(snap["quote"] == {"last": str(closes[bar]), "change": money(change),
                            "change_pct": money(change / session_open * 100)}, f"{label}: quote")
    after = [None] * (23 - bar)
    check(snap["pnl_by_bar"] == pnl[: bar + 1] + after, f"{label}: pnl_by_bar")
    check(snap["market_pnl"] == pnl[bar], f"{label}: market_pnl")
    check(snap["spend_by_bar"] == spend[: bar + 1] + after, f"{label}: spend_by_bar")
    api_validate("RunQuote", snap["quote"], label)
    for key, name in (("crew", "CrewMember"), ("crew_partial", "CrewMember"), ("lanes_partial", "RoomLane"),
                      ("phases", "RoomPhase"), ("votes", "RoomVote"), ("dissents", "RoomDissent"),
                      ("plan_levels", "PlanLevel")):
        for item in snap.get(key, []):
            api_validate(name, item, label)

# Ennead_8 @5 room cases (room.json target2_cases): shapes, and hit_bar only on target2 levels.
for snap in room.get("target2_cases", {}).get("snapshots", []):
    label = f"room.json target2_cases bar {snap['bar']}"
    for item in snap["plan_levels"]:
        api_validate("PlanLevel", item, label)
        check(("hit_bar" in item) == (item["kind"] == "target2"), f"{label}: hit_bar only on target2")
    check(snap["plan_levels"][0]["kind"] == "target2", f"{label}: target2 is the highest level")
for snap in room["snapshots"]:
    for item in snap.get("plan_levels", []):
        check("hit_bar" not in item, f"room.json bar {snap['bar']}: @3 levels carry no hit_bar")

# Plan negotiation grid (test-vectors/plan-negotiation.json): shape and re-derived money.
PLACEHOLDER = "PINNED_FROM_IMPL"
DUMMY_DIGEST = "sha256:" + "0" * 64
plan = vectors["plan-negotiation.json"]
pin_inputs = plan["inputs"]
qty = pin_inputs["proposal"]["quantity"]
crew_stop = Decimal(pin_inputs["proposal"]["stop_trigger"])
exit_t2 = pin_inputs["proposal"]["exit_policy"]
scale_qty = exit_t2["scale_out"]["quantity"]
entry_ref = Decimal(pin_inputs["entry_ref"])
reward_1 = money(scale_qty * (Decimal(exit_t2["scale_out"]["trigger_close_gte"]) - entry_ref))
check(len(plan["points"]) == plan["grid_shape"]["points"] == 13 * 8, "plan-negotiation: 13 x 8 grid")
check(sum(p["is_crew"] for p in plan["points"]) == 1, "plan-negotiation: exactly one crew point")
check(plan["points"] == sorted(plan["points"], key=lambda p: (Decimal(p["stop_trigger"]), Decimal(p["target2"]))),
      "plan-negotiation: order is stop then target2 ascending")
for point in plan["points"]:
    shaped = {**point, "terms_digest": DUMMY_DIGEST if point["terms_digest"] == PLACEHOLDER else point["terms_digest"]}
    api_validate("PlanPoint", shaped, f"plan-negotiation {point['stop_trigger']}/{point['target2']}")
    shift = qty * (crew_stop - Decimal(point["stop_trigger"]))
    check(point["planned_loss"] == money(Decimal(pin_inputs["proposal"]["planned_loss"]) + shift), "plan-negotiation: planned_loss")
    check(point["stress_loss"] == money(Decimal(pin_inputs["proposal"]["stress_loss"]) + shift), "plan-negotiation: stress_loss")
    check(point["reward_target1"] == reward_1, "plan-negotiation: reward_target1")
    check(point["reward_target2"] == money((qty - scale_qty) * (Decimal(point["target2"]) - entry_ref)), "plan-negotiation: reward_target2")
    check(point["blocking"] == any(i["blocking"] for i in point["issues"]), "plan-negotiation: blocking")
crew_point = next(p for p in plan["points"] if p["is_crew"])
check(crew_point == plan["crew"], "plan-negotiation: crew")
check((crew_point["reward_target2"], crew_point["reward_total"], crew_point["risk_reward_label"]) == ("16.05", "34.05", "1.4 to 1"),
      "plan-negotiation: crew r2 16.05, total 34.05, 1.4 to 1")
check(not crew_point["issues"], "plan-negotiation: the crew point has no issues")

# Exit-rule precedence (test-vectors/exit-rules.json): open = held - pending in every case.
for case in vectors["exit-rules.json"]["cases"]:
    for row in case.get("sequence", [case]):
        if "open" in row:
            check(row["open"] == row["held"] - row["pending"], f"exit-rules case {case['case']}: open")
        if row["expect"]:
            check(row["expect"]["qty"] <= row["held"] - row["pending"], f"exit-rules case {case['case']}: oversell")
            check(row["expect"]["close"] == row.get("close"), f"exit-rules case {case['case']}: expect.close")
            levels = {"ScaleOut": exit_t2["scale_out"]["trigger_close_gte"],
                      "FinalTarget": exit_t2["final_target"]["trigger_close_gte"],
                      "Trailing": exit_t2["trailing_exit"]["trigger_close_lte"]}
            check(row["expect"]["trigger"] == levels.get(row["expect"]["rule"], row["close"]),
                  f"exit-rules case {case['case']}: expect.trigger is the rule's level")

# Live-access gate truth table (test-vectors/live-access.json): every row follows the stated rules.
live = vectors["live-access.json"]
columns = live["columns"]
check(set(live["messages"]) == {*live["live_ready_order"], "review_required", "fixture_run"},
      "live-access.json: messages must cover every refusal")
for row in live["cases"]:
    c = dict(zip(columns, row))
    conn = c["connection"]
    ok = {
        "operator_disabled": c["operator_enabled"], "not_live_account": True,
        "no_connection": conn != "none", "robinhood_live": conn != "robinhood_mcp",
        "connection_not_alpaca_live": conn in ("none", "robinhood_mcp", "alpaca_live"),
        "no_paper_proof": c["paper_proof"], "no_limits": c["limits"] != "none",
        "invalid_limits": c["limits"] != "invalid", "no_authority": c["authority"] != "none",
        "revoked": not c["revoked"], "not_unlocked": c["unlocked"], "authority_expired": not c["expired"],
        "account_locked": c["entry_enabled"],
    }
    ready = next((k for k in live["live_ready_order"] if not ok[k]), None)
    if c["action"] == "exit":
        # R1-1: an exit needs only the operator flag on a live account.
        gate = None if ok["operator_disabled"] else "operator_disabled"
    elif ready:
        gate = ready
    elif c["automatic"] and c["authority"] != "auto":
        gate = "review_required"
    else:
        gate = None if c["run_source"] == "market" else "fixture_run"
    check((c["live_ready_refusal"], c["expect_refusal"]) == (ready, gate), f"live-access.json: {c['name']}")

# Equity anchor (numeric.json#equity_history.traded_anchor).
traded = vectors["numeric.json"]["equity_history"]["traded"]
anchored = vectors["numeric.json"]["equity_history"]["traded_anchor"]
points = [Decimal(p) for p in traded["points"]]
opening = Decimal(vectors["numeric.json"]["equity_history"]["opening_cash"])
check(anchored["changes"] == [money(b - a) for a, b in zip([opening, *points], points)], "equity anchor: changes")
pin = anchored["anchor"]
end = Decimal(traded["end"])
check(pin["date"] == anchored["dates"][pin["index"]], "equity anchor: date")
check(pin["change"] == money(end - points[pin["index"]]), "equity anchor: change")
check(pin["change_pct"] == money((end - points[pin["index"]]) / points[pin["index"]] * 100), "equity anchor: change_pct")
check(len(anchored["dates"]) == len(points), "equity anchor: dates")

# Database files are byte copies.
ddl = (CONTRACTS / "db" / "schema.sql").read_bytes()
parts = re.split(rb"(?m)^-- @migration (\S+)\n", ddl)
expected = {parts[i].decode(): parts[i + 1] for i in range(1, len(parts), 2)}
# Mirrored before the migration file lands (slice A3 copies it byte for byte); absent is allowed only for these.
PENDING_MIGRATIONS: set[str] = set()
for name, body in expected.items():
    path = ROOT / "db" / "migrations" / name
    if name in PENDING_MIGRATIONS and not path.exists():
        continue
    check(path.exists() and path.read_bytes() == body, f"db/migrations/{name} differs from schema.sql")
# Every migration file has a section: a missing one must fail, not pass silently.
for path in sorted((ROOT / "db" / "migrations").glob("*.sql")):
    check(path.name in expected, f"db/migrations/{path.name} has no section in contracts/db/schema.sql")
check((ROOT / "db" / "reference" / "core.sql").read_bytes() == (appendix / "core.sql").read_bytes(),
      "db/reference/core.sql differs from the appendix")

if failures:
    print("\n".join(failures), file=sys.stderr)
    sys.exit(1)
print("contracts ok")
