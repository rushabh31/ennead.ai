"""Slice N-B: the worker's ExitPolicy accepts the optional overnight time stop and omits it when absent."""

from typing import Any

import pytest
from pydantic import ValidationError
from test_autonomy_backend import _ctx_policy

from research_worker.models import ExitPolicy, SizingResult


def test_intraday_policy_omits_time_stop_session() -> None:
    dumped = ExitPolicy.model_validate(_ctx_policy()).model_dump(mode="json")
    assert "time_stop_session" not in dumped


def test_overnight_policy_round_trips_time_stop_session() -> None:
    policy = ExitPolicy.model_validate(_ctx_policy(time_stop_session=5))
    assert policy.model_dump(mode="json")["time_stop_session"] == 5


@pytest.mark.parametrize("bad", [0, 11])
def test_time_stop_session_out_of_range_is_refused(bad: int) -> None:
    with pytest.raises(ValidationError):
        ExitPolicy.model_validate(_ctx_policy(time_stop_session=bad))


def test_sizing_binding_accepts_stress() -> None:
    field: Any = SizingResult.model_fields["binding"].annotation
    assert "stress" in field.__args__
