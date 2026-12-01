"""Usage: python3 check_receipt.py fixture.json [exported-receipt-projection.json]"""
import argparse
import json
from datetime import datetime
from decimal import Decimal as D
from pathlib import Path

def read(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))

def project(f):
    unique = {}
    basis = proceeds = fees = D(0)
    held = 0
    for event in f["events"]:
        key = event["execution_id"]
        if key in unique:
            if unique[key] != event:
                raise ValueError("Conflicting execution payload for " + key)
            continue
        unique[key] = event
        qty = event["quantity"]
        px = D(event["price"])
        fee = D(event["fee"])
        if qty <= 0 or px <= 0 or fee < 0:
            raise ValueError("Invalid execution economics")
        if event["side"] == "buy":
            basis += qty * px
            held += qty
        elif event["side"] == "sell" and qty <= held:
            proceeds += qty * px
            held -= qty
        else:
            raise ValueError("Unexpected side or excess sale")
        fees += fee
    if held:
        raise ValueError("This acceptance case requires a fully closed position")
    gross = proceeds - basis
    llm = D(f["llm_direct"]) + D(f["llm_allocated"])
    stamp = lambda value: datetime.fromisoformat(value.replace("Z", "+00:00"))
    values = {
        "entry_reservation": f["planned_quantity"] * D(f["limit_price"]) + D(f["entry_fee_buffer"]),
        "entry_basis": basis, "exit_proceeds": proceeds,
        "gross_realized": gross, "broker_fees": fees,
        "broker_cash_after_fills": D(f["opening_broker_cash"]) + gross - fees,
        "llm_total": llm,
        "net_contribution": gross - fees - llm - D(f["other_allocated"])
    }
    return {
        "environment": f["environment"], "currency": f["currency"],
        "strategy_version": f["strategy_version"],
        "evidence_at_decision": [v["id"] for v in f["source_versions"]
            if stamp(v["known_at"]) <= stamp(f["decision_at"])],
        "unique_executions": len(unique), "open_quantity": held,
        **{key: format(value, ".2f") for key, value in values.items()}
    }

def compare(expected, actual):
    differences = {key: {"expected": value, "actual": actual.get(key)}
                   for key, value in expected.items() if actual.get(key) != value}
    if differences:
        raise SystemExit(json.dumps(differences, indent=2))

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture")
    parser.add_argument("receipt", nargs="?")
    args = parser.parse_args()
    fixture = read(args.fixture)
    expected = project(fixture)
    compare(expected, fixture["expected_receipt"])
    if args.receipt:
        compare(expected, read(args.receipt))
    print(json.dumps(expected, indent=2))
