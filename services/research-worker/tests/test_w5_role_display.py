"""role-outputs.v1 `display.kind`: a role output carries only the kinds a role may store; the
projected transcript keeps all eleven."""

import json
from pathlib import Path
from typing import get_args

import pytest
from pydantic import ValidationError

from research_worker.gateway.registry import ROLE_KINDS, response_schema
from research_worker.models import RoleDisplay, TapeDisplay, TapeKind

ROOT = Path(__file__).resolve().parents[3]
CONTRACT = json.loads((ROOT / "contracts" / "schemas" / "role-outputs.v1.json").read_text("utf-8"))
ROLE_KIND_ENUM = CONTRACT["properties"]["display"]["properties"]["kind"]["enum"]
DISPLAY = {"bar": 3, "title": "t", "detail": "d"}


def test_role_display_kind_is_the_contract_enum():
    kind = RoleDisplay.model_json_schema()["properties"]["kind"]
    assert kind["enum"] == ROLE_KIND_ENUM == ["Observe", "Decision", "Review"]


@pytest.mark.parametrize("kind", ROLE_KIND_ENUM)
def test_role_display_accepts_a_role_kind(kind):
    assert RoleDisplay.model_validate({**DISPLAY, "kind": kind}).kind == kind


@pytest.mark.parametrize("kind", sorted(set(get_args(TapeKind.__value__)) - set(ROLE_KIND_ENUM)))
def test_role_display_refuses_a_transcript_only_kind(kind):
    with pytest.raises(ValidationError):
        RoleDisplay.model_validate({**DISPLAY, "kind": kind})


def test_the_projected_transcript_keeps_every_tape_kind():
    assert TapeDisplay.model_fields["kind"].annotation is TapeKind
    assert len(get_args(TapeKind.__value__)) == 11


@pytest.mark.parametrize("role", sorted(ROLE_KINDS))
def test_response_schema_has_no_dangling_or_unused_tape_kind(role):
    schema = response_schema(role)
    assert "TapeKind" not in schema["$defs"]
    assert set(schema["$defs"]["RoleDisplay"]["properties"]["kind"]["enum"]) <= set(ROLE_KIND_ENUM)
