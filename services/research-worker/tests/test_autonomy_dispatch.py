"""The dispatcher hands a paper full-team run to the autonomous team only when it is switched on."""

from typing import Any

import pytest
from conftest import make_settings
from langgraph.checkpoint.memory import InMemorySaver
from test_autonomy_backend import RANKING, FakeApi, make_ctx

from research_worker.autonomy import dispatch
from research_worker.gateway.registry import Gateway
from research_worker.models import Ranking


class Api(FakeApi):
    def __init__(self, ctx: Any, ranking: dict[str, Any] = RANKING) -> None:
        super().__init__()
        self.ctx, self.ranking = ctx, ranking
        self.abstained: list[tuple[str, str]] = []

    def get_run_context(self, tenant_id, run_id):
        return self.ctx

    def score_run(self, tenant_id, run_id):
        return Ranking.model_validate(self.ranking)

    def abstain_run(self, tenant_id, run_id, code, message):
        self.abstained.append((code, message))


def start(api: Api, monkeypatch: pytest.MonkeyPatch, flag: str | None = "enabled") -> bool:
    if flag is None:
        monkeypatch.delenv(dispatch.FLAG, raising=False)
    else:
        monkeypatch.setenv(dispatch.FLAG, flag)
    settings = make_settings()
    return dispatch.start_run(
        api,  # type: ignore[arg-type]
        Gateway(api, settings),  # type: ignore[arg-type]
        settings,
        InMemorySaver(),
        api.ctx.tenant_id,
        api.ctx.run_id,
        lease_epoch=1,
    )


def test_off_by_default(monkeypatch):
    api = Api(make_ctx())
    assert start(api, monkeypatch, flag=None) is False
    assert api.submitted == [] and api.abstained == []


def test_a_paper_full_team_run_is_researched_and_proposed_by_the_team(monkeypatch):
    api = Api(make_ctx())
    assert start(api, monkeypatch) is True
    assert len(api.submitted) == 1
    proposal, sizing_id, ranking_id = api.submitted[0]
    assert proposal.instrument_id == "SYN:KITE" and proposal.quantity == 40
    assert (sizing_id, ranking_id) == ("size-1", "rank-1")
    assert api.abstained == []


@pytest.mark.parametrize(
    "over",
    [
        {"environment": "live"},
        {"variant": "baseline"},
        {"variant": "news_analyst"},
        {"run_source": "market", "market_symbol": "AAPL"},
    ],
)
def test_live_market_and_other_variants_stay_on_the_fixed_graph(monkeypatch, over):
    api = Api(make_ctx(**over))
    assert start(api, monkeypatch) is False
    assert api.submitted == [] and api.abstained == []


def test_nothing_eligible_abstains_the_run(monkeypatch):
    ranking = {
        **RANKING,
        "selected": None,
        "runner_up": None,
        "pairs": [{**p, "state": "Rejected", "rejection_code": "SPREAD"} for p in RANKING["pairs"]],
    }
    api = Api(make_ctx(), ranking)
    assert start(api, monkeypatch) is True
    assert api.submitted == []
    assert api.abstained and api.abstained[0][0] == "NO_ELIGIBLE_SCORE"


def test_a_real_model_mode_without_egress_stays_on_the_fixed_graph(monkeypatch):
    monkeypatch.setenv(dispatch.FLAG, "enabled")
    monkeypatch.delenv("DESK_ALLOW_MODEL_EGRESS", raising=False)
    api = Api(make_ctx())
    settings = make_settings(provider="profile")
    started = dispatch.start_run(
        api,  # type: ignore[arg-type]
        Gateway(api, settings),  # type: ignore[arg-type]
        settings,
        InMemorySaver(),
        api.ctx.tenant_id,
        api.ctx.run_id,
        lease_epoch=1,
    )
    assert started is False and api.submitted == []


# --- second review: transient errors retry, decisions are never rejected by mistake --------


from research_worker.api_client import ApiError
from research_worker.autonomy.runner import thread_id


def run_with(api: Api, saver: InMemorySaver, monkeypatch: pytest.MonkeyPatch) -> bool:
    monkeypatch.setenv(dispatch.FLAG, "enabled")
    settings = make_settings()
    return dispatch.start_run(
        api,  # type: ignore[arg-type]
        Gateway(api, settings),  # type: ignore[arg-type]
        settings,
        saver,
        api.ctx.tenant_id,
        api.ctx.run_id,
        lease_epoch=1,
    )


def test_a_transient_scoring_error_fails_the_job_and_the_retry_proposes(monkeypatch):
    class Flaky(Api):
        failed = False

        def score_run(self, tenant_id, run_id):
            if not self.failed:
                self.failed = True
                raise ApiError(503, "UNAVAILABLE", "try again")
            return super().score_run(tenant_id, run_id)

    api, saver = Flaky(make_ctx()), InMemorySaver()
    with pytest.raises(ApiError):
        run_with(api, saver, monkeypatch)
    assert api.abstained == [] and api.submitted == []
    assert run_with(api, saver, monkeypatch) is True
    assert len(api.submitted) == 1 and api.abstained == []


def test_a_server_error_at_submit_never_abstains_the_run(monkeypatch):
    class Broken(Api):
        def submit_proposal(self, *a):
            raise ApiError(500, "INTERNAL", "boom")

    api = Broken(make_ctx())
    with pytest.raises(ApiError):
        run_with(api, InMemorySaver(), monkeypatch)
    assert api.abstained == []


def test_a_policy_rejection_abstains_with_the_contract_code(monkeypatch):
    class Refusing(Api):
        def submit_proposal(self, *a):
            raise ApiError(422, "POLICY_REJECTED", "the mandate forbids this entry")

    api = Refusing(make_ctx())
    assert run_with(api, InMemorySaver(), monkeypatch) is True
    assert [c for c, _ in api.abstained] == ["POLICY_REJECTED"]


def test_a_run_that_already_has_a_decision_is_left_to_the_fixed_graph(monkeypatch):
    api = Api(make_ctx(decision={"decision_id": "d-1", "status": "pending_approval"}))
    assert run_with(api, InMemorySaver(), monkeypatch) is False
    assert api.submitted == [] and api.abstained == []


def test_a_market_run_without_a_symbol_is_not_eligible():
    assert dispatch.eligible(make_ctx()) is True
    assert dispatch.eligible(make_ctx(run_source="market", market_symbol="")) is False
    assert dispatch.eligible(make_ctx(fixture=None)) is False


def test_the_team_run_gets_its_outcome_review_so_the_receipt_can_finalise(monkeypatch):
    class Reviewing(Api):
        def __init__(self, ctx: Any) -> None:
            super().__init__(ctx)
            self.reviews: list[Any] = []

        def submit_outcome_review(self, tenant_id, run_id, ticket):
            self.reviews.append((run_id, ticket))
            return {}

    api, saver = Reviewing(make_ctx()), InMemorySaver()
    settings = make_settings()

    def review() -> bool:
        return dispatch.review_run(
            api,  # type: ignore[arg-type]
            Gateway(api, settings),  # type: ignore[arg-type]
            settings,
            saver,
            api.ctx.tenant_id,
            api.ctx.run_id,
            1,
        )

    # not a team run yet: the review job is not ours
    assert review() is False and api.reviews == []
    assert run_with(api, saver, monkeypatch) is True
    assert saver.get_tuple({"configurable": {"thread_id": thread_id(api.ctx)}}) is not None
    assert review() is True
    assert len(api.reviews) == 1 and api.reviews[0][0] == api.ctx.run_id
    assert "SYN:KITE" in api.reviews[0][1]


def anthropic_ctx(**over: Any):
    c = make_ctx()
    profiles = [
        p.model_copy(update={"provider": "anthropic", "model_ref": "m"}) for p in c.profiles
    ]
    return c.model_copy(update={"profiles": profiles, **over})


class Keys(Api):
    endpoint = "https://api.anthropic.com"
    fetched = 0

    def get_provider_credential(self, tenant_id, provider_id):
        from research_worker.models import ProviderCredential

        self.fetched += 1
        return ProviderCredential(
            provider_type="anthropic", endpoint=self.endpoint, method="session", key="k"
        )


def live(api: Keys, monkeypatch: pytest.MonkeyPatch, egress: str | None):
    if egress is None:
        monkeypatch.delenv("DESK_ALLOW_MODEL_EGRESS", raising=False)
    else:
        monkeypatch.setenv("DESK_ALLOW_MODEL_EGRESS", egress)
    settings = make_settings(provider="live")
    gateway = Gateway(api, settings)  # type: ignore[arg-type]
    monkeypatch.setattr(gateway, "_tariff", lambda profile: object())
    return dispatch.live_model(api, gateway, settings, api.ctx, 1)  # type: ignore[arg-type]


def test_without_the_egress_flag_no_key_is_even_fetched(monkeypatch):
    api = Keys(anthropic_ctx())
    assert live(api, monkeypatch, egress=None) is None
    assert api.fetched == 0


def test_a_key_is_never_sent_to_another_host_or_over_http(monkeypatch):
    for endpoint in ["http://api.anthropic.com", "https://evil.example"]:
        api = Keys(anthropic_ctx())
        api.endpoint = endpoint
        assert live(api, monkeypatch, egress="1") is None


def test_a_missing_credential_falls_back_instead_of_killing_the_job(monkeypatch):
    class NoKey(Keys):
        def get_provider_credential(self, tenant_id, provider_id):
            raise ApiError(404, "NO_CREDENTIAL", "none stored")

    assert live(NoKey(anthropic_ctx()), monkeypatch, egress="1") is None


def test_roles_pinned_to_different_models_are_refused(monkeypatch):
    c = anthropic_ctx()
    mixed = [
        p.model_copy(update={"model_ref": "other"}) if p.role == "challenger" else p
        for p in c.profiles
    ]
    api = Keys(c.model_copy(update={"profiles": mixed}))
    assert live(api, monkeypatch, egress="1") is None


def test_the_same_model_for_every_role_with_egress_builds_a_metered_model(monkeypatch):
    assert live(Keys(anthropic_ctx()), monkeypatch, egress="1") is not None


def test_with_the_flag_off_the_worker_makes_no_extra_call(monkeypatch):
    from types import SimpleNamespace
    from uuid import uuid4

    from research_worker.cli import Worker

    class Untouchable:
        def __getattr__(self, name):
            raise AssertionError(f"{name} should not be called")

    monkeypatch.delenv(dispatch.FLAG, raising=False)
    graph = SimpleNamespace(checkpointer=InMemorySaver())
    worker = Worker(make_settings(), Untouchable(), Untouchable(), graph, Untouchable())  # type: ignore[arg-type]
    for kind in ["run.start", "run.resume", "run.watch"]:
        job = SimpleNamespace(kind=kind, tenant_id=uuid4(), run_id=uuid4(), lease_epoch=1)
        assert worker.team_started(job) is False  # type: ignore[arg-type]
    # a review job for a run the team never touched is not ours either
    job = SimpleNamespace(kind="run.review", tenant_id=uuid4(), run_id=uuid4(), lease_epoch=1)
    assert worker.team_started(job) is False  # type: ignore[arg-type]
