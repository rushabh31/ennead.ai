#!/usr/bin/env python3
"""Validates the responses recorded by the acceptance run against both OpenAPI documents.

Run after `cargo test -p acceptance`, which writes `target/acceptance-responses/*.jsonl`
(delete that directory first to check one run only). Needs `jsonschema`, `referencing` and
`PyYAML`; the `/internal/v1` responses are also parsed with the research worker's own models
through its virtualenv (`internal_models.py`).

Fails when a response does not match its schema, when its status is not declared for the
operation (errors must then match the shared `Error` schema), or when an operation has no
recorded successful response.
"""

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
RECORDS = ROOT / "target" / "acceptance-responses"
BASE = "https://desk.local/contracts/"
METHODS = {"get", "post", "put", "patch", "delete"}


def pointer(*parts: str) -> str:
    return "/".join(p.replace("~", "~0").replace("/", "~1") for p in parts)


def main() -> int:
    schemas = [json.loads(p.read_text("utf-8")) for p in sorted((CONTRACTS / "schemas").glob("*.json"))]
    resources = [(s["$id"], Resource.from_contents(s)) for s in schemas]
    documents = {}
    for name in ("desk-api.v1.yaml", "internal.v1.yaml"):
        uri = f"{BASE}openapi/{name}"
        documents[uri] = yaml.safe_load((CONTRACTS / "openapi" / name).read_text("utf-8"))
        resources.append((uri, Resource.from_contents(documents[uri], default_specification=DRAFT202012)))
    registry = Registry().with_resources(resources)

    operations = []  # (method, regex, literal segments, id, uri, template, definition)
    for uri, document in documents.items():
        for template, item in document["paths"].items():
            for method, definition in item.items():
                if method not in METHODS:
                    continue
                regex = re.compile("^" + re.sub(r"\\\{[^/]+?\\\}", "[^/]+", re.escape(template)) + "$")
                literals = sum(not s.startswith("{") for s in template.split("/"))
                operations.append((method.upper(), regex, literals, definition["operationId"], uri,
                                   template, definition))

    records = []
    for path in sorted(RECORDS.glob("*.jsonl")):
        records += [json.loads(line) for line in path.read_text("utf-8").splitlines() if line]
    if not records:
        print(f"no recorded responses under {RECORDS}: run the acceptance tests first")
        return 1

    failures: dict[str, int] = {}
    covered: set[str] = set()
    unmatched: set[str] = set()
    checked = 0

    def fail(message: str) -> None:
        failures[message] = failures.get(message, 0) + 1

    for record in records:
        path = record["path"].split("?")[0]
        matches = [o for o in operations if o[0] == record["method"] and o[1].match(path)]
        if not matches:
            unmatched.add(f"{record['method']} {path}")
            continue
        method, _, _, operation, uri, template, definition = max(matches, key=lambda o: o[2])
        status = str(record["status"])
        response = definition.get("responses", {}).get(status)
        success = status.startswith("2")
        if success:
            covered.add(operation)
        if response is None:
            if success:
                fail(f"{operation}: status {status} is not declared")
                continue
            ref = f"{BASE}schemas/defs.v1.json#/$defs/Error"
        else:
            where = ["paths", template, method.lower(), "responses", status]
            if "$ref" in response:
                where = response["$ref"].removeprefix("#/").split("/")
                response = documents[uri]
                for part in where:
                    response = response[part]
            content = response.get("content", {})
            media = "application/json"
            if media not in content:
                continue  # no JSON body is declared (204, event stream, CSV)
            if "schema" not in content[media]:
                continue
            ref = f"{uri}#/{pointer(*where, 'content', media, 'schema')}"
        if "format=json" not in record["path"] and path.endswith("/events") and method == "GET":
            continue
        checked += 1
        validator = Draft202012Validator({"$ref": ref}, registry=registry)
        for error in validator.iter_errors(record["body"]):
            at = "/".join("*" if isinstance(p, int) else str(p) for p in error.path)
            fail(f"{operation} {status} at /{at}: {error.message[:200]}")

    # Operations whose 2xx no automated run can record, covered by a validated example in
    # contracts/examples/fix-wave.json ("covers": <operationId>; validate_contracts.py checks the
    # instance against the operation's 200 schema). Only the operations listed here qualify.
    example_only = {"unlockLiveAccess"}  # needs a real Alpaca live account read
    examples = json.loads((CONTRACTS / "examples" / "fix-wave.json").read_text("utf-8"))["examples"]
    by_example = {e["covers"] for e in examples if e.get("covers") in example_only} - covered
    for operation in sorted(by_example):
        print(f"covered by example only: {operation}")
    covered |= by_example

    missing = sorted({o[3] for o in operations} - covered)
    print(f"{len(records)} responses, {checked} validated, "
          f"{len(covered)}/{len(operations)} operations with a successful response")
    for line in sorted(unmatched):
        print(f"not in the contract: {line}")
    for operation in missing:
        print(f"no successful response recorded: {operation}")
    for message, count in sorted(failures.items()):
        print(f"FAIL ({count}x) {message}")

    python = ROOT / "services" / "research-worker" / ".venv" / "bin" / "python"
    models = subprocess.run(
        [str(python), str(ROOT / "tests" / "contract" / "internal_models.py"), str(RECORDS)],
        check=False,
    )
    if failures or missing or models.returncode != 0:
        return 1
    print("openapi conformance ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
