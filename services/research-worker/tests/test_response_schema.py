"""The schema sent to a real provider must be self-contained.

Found on the first run against real Groq (2026-12-01): `response_schema` copied `RoleDisplay` into
`$defs` but not the `TapeKind` it refers to, so the provider refused every call with HTTP 400
"json-pointer ... #/$defs/TapeKind not found". The fixture provider never resolves the schema.
"""

from typing import Any

import pytest

from research_worker.gateway.registry import OUTPUT_MODELS, response_schema


def refs(node: Any) -> set[str]:
    if isinstance(node, dict):
        found = {node["$ref"]} if isinstance(node.get("$ref"), str) else set()
        return found.union(*(refs(v) for v in node.values()))
    if isinstance(node, list):
        return set().union(*(refs(v) for v in node))
    return set()


@pytest.mark.parametrize("role", sorted(OUTPUT_MODELS))
def test_every_ref_in_the_response_schema_resolves(role: str) -> None:
    schema = response_schema(role)
    prefix = "#/$defs/"
    for ref in refs(schema):
        assert ref.startswith(prefix), ref
        assert ref.removeprefix(prefix) in schema["$defs"], f"{role}: dangling {ref}"


@pytest.mark.parametrize("role", sorted(OUTPUT_MODELS))
def test_shared_definitions_are_the_envelope_ones(role: str) -> None:
    """A role body may not shadow an envelope definition with a different one."""
    from research_worker.models import RoleOutput

    envelope = RoleOutput.model_json_schema(mode="serialization")["$defs"]
    for name, schema in response_schema(role)["$defs"].items():
        if name in envelope and name != "RoleDisplay":  # narrowed per role, see test_round3_rw
            assert schema == envelope[name], f"{role}: {name} differs from the envelope's"
