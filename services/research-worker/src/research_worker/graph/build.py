"""Owner: task E. The durable research graph (design doc section 9).

Nodes: freeze, plan, collect (Send fan-out), challenge, select, authority, watch, review.
Trace events are appended in a fixed role order: parallel `collect` results are posted by the
following node, and the challenger's event is posted after the selector's (tape bars 8, 9).
Replaying a node is safe: reservations, events and proposals are idempotent on the server.
"""

import logging
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from decimal import Decimal
from operator import add
from typing import Annotated, Any, TypedDict
from uuid import UUID

from langchain_core.runnables import RunnableConfig
from langgraph.checkpoint.base import BaseCheckpointSaver
from langgraph.graph import END, START, StateGraph
from langgraph.graph.state import CompiledStateGraph
from langgraph.types import Send, interrupt

from research_worker.api_client import ApiError, InternalApi
from research_worker.config import load_settings
from research_worker.context import CriticalFieldsDoNotFit, build_context, digest
from research_worker.gateway.base import Abstain, ModelRequest, estimate_tokens
from research_worker.gateway.fixture import load_session
from research_worker.gateway.registry import (
    MIN_DEADLINE_S,
    Gateway,
    logical_invocation,
    uses_fixture,
)
from research_worker.market_news import stories_for
from research_worker.models import (
    ChallengeOutput,
    CoordinatorOutput,
    EvidenceCitation,
    EvidenceItem,
    FeatureSet,
    Proposal,
    Ranking,
    ReviewOutput,
    RoleOutput,
    RunContext,
    RunnerUp,
    SizingResult,
    ToolCall,
)

log = logging.getLogger(__name__)

GRAPH_REVISION = "desk-graph@1"
ROLE_ORDER = [
    "coordinator",
    "news_analyst",
    "technical_analyst",
    "quant_researcher",
    "strategy_selector",
    "challenger",
    "portfolio_planner",
    "position_monitor",
    "outcome_reviewer",
]
COLLECT_ROLES = ["news_analyst", "technical_analyst", "quant_researcher"]
NODE_OF_ROLE = {
    "coordinator": "plan",
    "news_analyst": "collect",
    "technical_analyst": "collect",
    "quant_researcher": "collect",
    "strategy_selector": "select",
    "challenger": "challenge",
    "portfolio_planner": "select",
}
DEFAULT_DEADLINE_MS = 45_000
# the roles whose events a role consumes (mirrors the server); the monitor and the reviewer are
# triggered by gateway events, which only the server knows
UPSTREAM_ROLES = {
    "news_analyst": ["coordinator"],
    "technical_analyst": ["coordinator"],
    "quant_researcher": ["coordinator"],
    "strategy_selector": COLLECT_ROLES,
    "challenger": COLLECT_ROLES,
    "portfolio_planner": ["strategy_selector", "challenger"],
}
TOOL_NAMES = ("score", "size_preview", "scenario")
# The roles that call a model on a Market run (mirrors the desk's `usage::market_roles`). Live
# keeps the News analyst only; on paper the crew adds typed observations (user, 2026-12-03, D7 b),
# within the desk's $5.00/day Market model cap. Rust still scores, sizes and decides either way.
MARKET_ROLES = ("news_analyst",)
# Technical and Quant join once the desk serves Market feature and scenario ids for them to cite.
PAPER_MARKET_ROLES = ("news_analyst", "challenger")


def market_roles(environment: str) -> tuple[str, ...]:
    return PAPER_MARKET_ROLES if environment == "paper" else MARKET_ROLES


# Why a Market role made no model call, as the code the desk turns into the lane's line.
NO_CALL_CODES = {
    "BUDGET_EXHAUSTED": "budget_exhausted",
    "PROFILE_REVOKED": "profile_revoked",
    "PROVIDER_OUTAGE": "provider_outage",
    "DEADLINE": "deadline",
    "SCHEMA_FAILURE": "schema_failure",
}


def merge(left: dict | None, right: dict | None) -> dict:
    """Stable regardless of the order parallel branches finish in."""
    merged = {**(left or {}), **(right or {})}
    return dict(sorted(merged.items()))


def parent_events(role: str, event_ids: dict[str, str]) -> list[str]:
    """The events that produced a role's inputs, walking past roles the variant skipped."""
    roles = UPSTREAM_ROLES.get(role, [])
    while roles:
        found = [event_ids[r] for r in roles if r in event_ids]
        if found:
            return found
        roles = list(dict.fromkeys(u for r in roles for u in UPSTREAM_ROLES.get(r, [])))
    return []


class State(TypedDict, total=False):
    tenant_id: str
    run_id: str
    revision: Annotated[int, add]
    variant: str
    snapshot_id: str
    mandate_revision: int
    required_roles: list[str]
    findings: Annotated[dict, merge]
    # per role: node_id, input_hash, usage attempt ids and audit data of the finding
    event_meta: Annotated[dict, merge]
    # per role: the id of its appended trace event
    event_ids: Annotated[dict, merge]
    # per role: {code, message} for a collect branch that could not finish
    conflicts: Annotated[dict, merge]
    reservation_ids: Annotated[dict, merge]
    deadline_at: float
    ranking_id: str
    sizing_id: str
    decision_id: str
    decision_digest: str
    decision_expires_at: str
    authority: str
    terminal_reason: str


def _ids(state: dict) -> tuple[UUID, UUID]:
    return UUID(state["tenant_id"]), UUID(state["run_id"])


def _lease_epoch(config: RunnableConfig) -> int:
    return int(config.get("configurable", {}).get("lease_epoch", 1))


class Nodes:
    def __init__(self, api: InternalApi, gateway: Gateway):
        self.api = api
        self.gateway = gateway

    def context(self, state: dict) -> RunContext:
        return self.api.get_run_context(*_ids(state))

    # --- shared steps ------------------------------------------------------------------

    def tools(self, ctx: RunContext) -> tuple[Ranking, SizingResult]:
        """Rust ranks and sizes; the models only explain."""
        ranking = self.api.score_run(ctx.tenant_id, ctx.run_id)
        selected = ranking.selected
        if selected is None or not selected.instrument_id or not selected.strategy_version:
            why = ranking.strongest_rejection
            raise Abstain(
                "NO_ELIGIBLE_SCORE",
                "no eligible strategy scored above zero"
                + (f" ({why.code})" if why and why.code else ""),
            )
        try:
            sizing = self.api.size_preview(
                ctx.tenant_id, ctx.run_id, selected.instrument_id, selected.strategy_version
            )
        except ApiError as e:
            if e.status != 422:
                raise
            raise Abstain("NO_ELIGIBLE_SCORE", e.message) from e
        if sizing.quantity < 1:
            raise Abstain("NO_ELIGIBLE_SCORE", sizing.gate_message or "the sized quantity is zero")
        return ranking, sizing

    def scenario(self, ctx: RunContext, ranking: Ranking, sizing: SizingResult) -> dict:
        selected = ranking.selected
        assert selected and selected.instrument_id and selected.strategy_version
        return self.api.evaluate_scenario(
            ctx.tenant_id,
            ctx.run_id,
            selected.instrument_id,
            selected.strategy_version,
            sizing.quantity,
            sizing.stress_exit_price,
        )

    def call(
        self,
        ctx: RunContext,
        role: str,
        config: RunnableConfig,
        tool_results: dict[str, str] | None = None,
        tool_facts: dict[str, Any] | None = None,
        deadline: float | None = None,
        round_: int = 1,
        refresh_ids: list[str] | None = None,
    ) -> tuple[RoleOutput, dict]:
        """One role call. Returns the output and the metadata its trace event needs."""
        node_id = {"position_monitor": "watch", "outcome_reviewer": "review"}.get(
            role
        ) or NODE_OF_ROLE[role]
        snapshot_id = ctx.snapshot.snapshot_id
        evidence: list[EvidenceItem] = []
        features: list[FeatureSet] = []
        if not ctx.is_market and ctx.fixture is not None:
            evidence = self.api.get_snapshot_evidence(ctx.tenant_id, snapshot_id, refresh_ids)
            # pinned AND known by the decision time: a pin the desk got wrong never reaches a model
            evidence = [
                e
                for e in evidence
                if e.ref in ctx.snapshot.evidence_refs and e.known_at <= ctx.snapshot.as_of
            ]
            session = load_session(self.gateway.settings.fixtures_dir, ctx.fixture)
            features = [
                self.api.get_snapshot_features(
                    ctx.tenant_id, snapshot_id, session["primary_instrument"]
                )
            ]
        # A Market run's News analyst reads labelled vendor news, never fixture evidence: only
        # the stories whose refs the run's snapshot pinned at start (the desk serves their current text).
        news = [
            s
            for s in stories_for(self.api, ctx, role)
            if s.evidence_ref in ctx.snapshot.evidence_refs
        ]
        profile = next((p for p in ctx.profiles if p.role == role), None)
        if profile is None:
            raise Abstain("SCHEMA_FAILURE", f"no pinned profile for {role}")
        facts = f"Tool results\n{tool_facts}" if tool_facts else ""
        budget = (
            profile.limits.context_tokens
            - profile.limits.max_output_tokens
            - estimate_tokens(facts)
        )
        try:
            built = build_context(ctx, role, evidence, features, budget, news)
        except CriticalFieldsDoNotFit as e:
            raise Abstain("SCHEMA_FAILURE", str(e)) from e
        messages = built.messages
        context_digest = built.context_digest
        if facts:
            messages = [*messages, {"role": "user", "content": facts}]
            context_digest = digest(messages)
        request = ModelRequest(
            model=profile.model_ref,
            messages=messages,
            tool_results=tool_results or {},
            included_ids=built.included_ids,
            excluded_ids=built.excluded_ids,
            prompt_digest=built.prompt_digest,
            context_digest=context_digest,
            deadline=deadline,
            lease_epoch=_lease_epoch(config),
        )
        output = self.gateway.invoke_role(ctx, role, node_id, request, round_)
        invocation = logical_invocation(role, node_id, round_)
        results = tool_results or {}
        tool_calls = [{"tool": t, "result_id": results[t]} for t in TOOL_NAMES if t in results]
        tool_calls += [
            {"tool": "route.skipped", "result_id": note}
            for note in self.gateway.route_notes(ctx.run_id, invocation)
        ]
        by_ref = {
            e.ref: EvidenceCitation(ref=e.ref, publisher=e.publisher, observed_at=e.known_at)
            for e in evidence
        }
        for story in news:
            by_ref[story.evidence_ref] = EvidenceCitation(
                ref=story.evidence_ref,
                publisher=", ".join(story.sources[:3]) or "vendor",
                observed_at=story.first_published_at,
            )
        meta = {
            "node_id": node_id,
            "input_hash": context_digest,
            "attempt_ids": self.gateway.attempt_ids(ctx.run_id, invocation),
            "tool_calls": tool_calls,
            "reasoning_tokens": self.gateway.reasoning_tokens(ctx.run_id, invocation),
            "evidence": [by_ref[ref].model_dump(mode="json") for ref in built.included_ids],
        }
        return output, meta

    def append(
        self,
        ctx: RunContext,
        output: RoleOutput,
        meta: dict,
        config: RunnableConfig,
        event_ids: dict[str, str],
    ) -> None:
        """Appends the role's event and records its id in `event_ids`."""
        # run-clock time: the display bar, ordered inside the bar by role index; a Market run is
        # on the wall clock (the desk stamps the event itself)
        occurred = (
            datetime.now(UTC)
            if ctx.is_market
            else ctx.clock.session_start
            + timedelta(minutes=output.display.bar, seconds=ROLE_ORDER.index(output.role))
        )
        parents = parent_events(output.role, event_ids)
        try:
            appended = self._append(ctx, output, meta, config, occurred, parents)
        except ApiError as e:
            # the desk refused the event as invalid: retrying the job cannot change that
            if e.status in (400, 422) and e.code == "VALIDATION":
                raise Abstain("SCHEMA_FAILURE", f"{output.role}: {e.message}") from e
            raise
        event_ids[output.role] = str(appended["event_id"])

    def _append(
        self,
        ctx: RunContext,
        output: RoleOutput,
        meta: dict,
        config: RunnableConfig,
        occurred: datetime,
        parents: list[str],
    ) -> dict:
        return self.api.append_role_event(
            ctx.tenant_id,
            ctx.run_id,
            output,
            node_id=meta["node_id"],
            lease_epoch=_lease_epoch(config),
            input_hash=meta["input_hash"],
            occurred_at=occurred,
            usage_attempt_ids=meta["attempt_ids"],
            tool_calls=[ToolCall.model_validate(c) for c in meta.get("tool_calls", [])],
            reasoning_tokens=meta.get("reasoning_tokens"),
            evidence=[EvidenceCitation.model_validate(e) for e in meta.get("evidence", [])],
            parent_event_ids=parents,
            causation_id=parents[-1] if parents else None,
        )

    def abstain(self, state: dict, error: Abstain) -> dict:
        tenant, run = _ids(state)
        log.info("run %s abstains: %s", run, error)
        try:
            self.api.abstain_run(tenant, run, error.reason_code, error.message)
        except ApiError as e:
            # the server may already have closed the run (policy rejection, deadline)
            if e.status not in (409, 422):
                raise
            log.warning("abstain refused for run %s: %s", run, e)
        return {"terminal_reason": error.reason_code, "revision": 1}

    # --- nodes ---------------------------------------------------------------------------

    def market(self, state: dict, ctx: RunContext, config: RunnableConfig) -> dict:
        """A Market run (FIX3-NEWS). The server already scored, sized, gated and decided it at
        start (or abstained it); role output here is commentary and evidence only. On a live run
        only the News analyst calls a model, on the vendor news pinned in the run's snapshot; on
        a paper run the crew (`PAPER_MARKET_ROLES`) adds typed observations of the run's facts.
        Nothing here proposes, sizes, scores or abstains: a refused or failed call is logged (and
        its reason recorded) and the job ends, so a model's text can never change the run."""
        done = {"terminal_reason": "MARKET_COMMENTARY", "revision": 1}
        roles: list[str] = []
        for role in market_roles(ctx.environment):
            profile = next((p for p in ctx.profiles if p.role == role), None)
            news = role == "news_analyst"
            if profile is None or (news and not ctx.snapshot.evidence_refs):
                # the desk wrote the News analyst's reason at start; a crew lane has none yet
                log.info("market run %s: no %s call (no pinned news or profile)", ctx.run_id, role)
                if not news:
                    self.no_model_call(ctx, role, "profile_revoked")
                continue
            if uses_fixture(profile) and news:
                # a fixture-credential profile: the desk wrote this lane's reason at start
                log.info("market run %s: %s uses the fixture provider", ctx.run_id, role)
                continue
            if uses_fixture(profile) or self.gateway.settings.provider == "fixture":
                # the fixture provider has no recording for a Market run: say so, by code
                self.no_model_call(ctx, role, "fixture_provider")
                continue
            roles.append(role)
        deadline = self.gateway.clock() + DEFAULT_DEADLINE_MS / 1000
        # reserve every role's worst case before any call (spec 9); a refused one abstains alone
        callers: list[str] = []
        for role in roles:
            try:
                if role == "news_analyst" and not [
                    s
                    for s in stories_for(self.api, ctx, role)
                    if s.evidence_ref in ctx.snapshot.evidence_refs
                ]:
                    log.info("market run %s: the snapshot's news is no longer served", ctx.run_id)
                    continue
                if self.gateway.stored_result(ctx, role, NODE_OF_ROLE[role]) is None:
                    self.gateway.reserve(ctx, role, NODE_OF_ROLE[role])
                callers.append(role)
            except Abstain as e:
                self.market_refusal(ctx, role, e)
            except ApiError as e:
                if e.status >= 500:
                    raise  # transient: the job is retried; stored results are reused
                log.warning("market run %s: the desk refused %s: %s", ctx.run_id, role, e)
                if role != "news_analyst":
                    # a crew lane has no start line: every exit leaves its reason
                    self.no_model_call(ctx, role, "provider_outage")
        event_ids: dict[str, str] = {}
        for role in callers:
            try:
                output, meta = self.call(ctx, role, config, deadline=deadline)
                self.append(ctx, output, meta, config, event_ids)
            except Abstain as e:
                self.market_refusal(ctx, role, e)
            except ApiError as e:
                if e.status >= 500:
                    raise  # transient: the job is retried; stored results are reused
                log.warning("market run %s: the desk refused %s: %s", ctx.run_id, role, e)
                if role != "news_analyst":
                    # a crew lane has no start line: every exit leaves its reason
                    self.no_model_call(ctx, role, "provider_outage")
        return done

    def market_refusal(self, ctx: RunContext, role: str, e: Abstain) -> None:
        """A Market role that made no model call abstains alone; the run is never touched."""
        log.warning("market run %s: %s made no model call: %s", ctx.run_id, role, e)
        code = NO_CALL_CODES.get(e.reason_code)
        if code is None and role != "news_analyst":
            code = "provider_outage"  # a crew lane has no start line: always leave a reason
        if code is not None:
            self.no_model_call(ctx, role, code)

    def no_model_call(self, ctx: RunContext, role: str, code: str) -> None:
        """Records why a Market role made no call; a refusal is logged, never fatal."""
        try:
            self.api.record_no_model_call(ctx.tenant_id, ctx.run_id, role, code)
        except ApiError as e:
            if e.status >= 500:
                raise
            log.warning(
                "market run %s: the desk refused the reason for %s: %s", ctx.run_id, role, e
            )

    def freeze(self, state: State, config: RunnableConfig) -> dict:
        ctx = self.context(dict(state))
        if ctx.is_market:
            return self.market(dict(state), ctx, config)
        if ctx.variant == "baseline":
            return {"terminal_reason": "BASELINE", "revision": 1}
        profiles = {p.role: p for p in ctx.profiles}
        problems = []
        if ctx.graph_revision != GRAPH_REVISION:
            log.warning("run pins graph %s, worker runs %s", ctx.graph_revision, GRAPH_REVISION)
        if not ctx.snapshot.digest.startswith("sha256:") or len(ctx.snapshot.digest) != 71:
            problems.append("snapshot digest is malformed")
        if not ctx.snapshot.evidence_refs:
            problems.append("snapshot pins no evidence")
        missing = [r for r in ctx.required_roles if r not in profiles]
        if missing or "coordinator" not in ctx.required_roles:
            problems.append(f"pinned profiles are incomplete: {', '.join(missing)}")
        if any(p.environment != ctx.environment for p in ctx.profiles):
            problems.append("a pinned profile belongs to another environment")
        if problems:
            return self.abstain(dict(state), Abstain("STALE_SNAPSHOT", "; ".join(problems)))
        return {
            "variant": ctx.variant,
            "snapshot_id": ctx.snapshot.snapshot_id,
            "mandate_revision": ctx.mandate.revision,
            "required_roles": list(ctx.required_roles),
            "revision": 1,
        }

    def plan(self, state: State, config: RunnableConfig) -> dict:
        ctx = self.context(dict(state))
        started = self.gateway.clock()
        deadline = started + DEFAULT_DEADLINE_MS / 1000
        try:
            if self.gateway.settings.provider != "fixture":
                # firm review #8: a run Rust cannot score, size or gate spends no model turn;
                # the fixture provider keeps its recorded order (replays depend on it)
                self.tools(ctx)
            reservations = {
                role: str(self.gateway.reserve(ctx, role, NODE_OF_ROLE[role]))
                for role in ROLE_ORDER
                if role in state["required_roles"]
                and role in NODE_OF_ROLE
                # a recorded result is reused: nothing to reserve for it
                and self.gateway.stored_result(ctx, role, NODE_OF_ROLE[role]) is None
            }
            output, meta = self.call(ctx, "coordinator", config, deadline=deadline)
        except Abstain as e:
            return self.abstain(dict(state), e)
        event_ids: dict[str, str] = {}
        try:
            self.append(ctx, output, meta, config, event_ids)
        except Abstain as e:
            return self.abstain(dict(state), e)
        assert isinstance(output.output, CoordinatorOutput)
        # a model may shorten the research envelope, never extend it and never below the floor:
        # one real run abstained "deadline passed before news_analyst" on its own 1 s (G4)
        wanted = min(output.output.deadline_ms, DEFAULT_DEADLINE_MS) / 1000
        deadline = started + max(MIN_DEADLINE_S, wanted)
        return {
            "findings": {"coordinator": output.model_dump(mode="json")},
            "event_meta": {"coordinator": meta},
            "event_ids": event_ids,
            "reservation_ids": reservations,
            "deadline_at": deadline,
            "revision": 1,
        }

    def collect(self, task: dict, config: RunnableConfig) -> dict:
        role = task["role"]
        try:
            ctx = self.context(task)
            results: dict[str, str] = {}
            facts: dict[str, Any] = {}
            if role == "quant_researcher":
                ranking, sizing = self.tools(ctx)
                scenario = self.scenario(ctx, ranking, sizing)
                results = _tool_results(ranking, sizing, scenario)
                facts = {"scenario": scenario}
            output, meta = self.call(
                ctx, role, config, results, facts, deadline=task["deadline_at"]
            )
        except Abstain as e:
            return {
                "conflicts": {role: {"code": e.reason_code, "message": e.message}},
                "revision": 1,
            }
        return {
            "findings": {role: output.model_dump(mode="json")},
            "event_meta": {role: meta},
            "revision": 1,
        }

    def challenge(self, state: State, config: RunnableConfig) -> dict:
        ctx = self.context(dict(state))
        findings = state.get("findings", {})
        event_ids = dict(state.get("event_ids", {}))
        for role in COLLECT_ROLES:
            if role in findings:
                try:
                    self.append(
                        ctx,
                        RoleOutput.model_validate(findings[role]),
                        state["event_meta"][role],
                        config,
                        event_ids,
                    )
                except Abstain as e:
                    return self.abstain(dict(state), e)
        failed = state.get("conflicts", {})
        for role in COLLECT_ROLES:
            if role in failed:
                return self.abstain(
                    dict(state), Abstain(failed[role]["code"], failed[role]["message"])
                )
        if "challenger" not in state["required_roles"]:
            return {"event_ids": event_ids, "revision": 1}
        try:
            ranking, sizing = self.tools(ctx)
            scenario = self.scenario(ctx, ranking, sizing)
            results = _tool_results(ranking, sizing, scenario)
            output, meta = self.call(
                ctx,
                "challenger",
                config,
                results,
                {"scenario": scenario},
                deadline=state["deadline_at"],
            )
            assert isinstance(output.output, ChallengeOutput)
            if output.output.requests_evidence and output.output.severity != "hard":
                # at most one targeted evidence refresh
                cited = sorted({i for o in output.output.objections for i in o.evidence_ids})
                output, second = self.call(
                    ctx,
                    "challenger",
                    config,
                    results,
                    {"scenario": scenario},
                    deadline=state["deadline_at"],
                    round_=2,
                    refresh_ids=cited or None,
                )
                meta = {
                    **second,
                    "attempt_ids": meta["attempt_ids"] + second["attempt_ids"],
                    "reasoning_tokens": _total(meta, second, "reasoning_tokens"),
                }
        except Abstain as e:
            return self.abstain(dict(state), e)
        assert isinstance(output.output, ChallengeOutput)
        update = {
            "findings": {"challenger": output.model_dump(mode="json")},
            "event_meta": {"challenger": meta},
            "event_ids": event_ids,
        }
        if output.output.severity == "hard":
            try:
                self.append(ctx, output, meta, config, event_ids)
            except Abstain as e:
                return {**update, **self.abstain(dict(state), e)}
            claims = "; ".join(o.claim for o in output.output.objections) or output.summary
            return {**update, **self.abstain(dict(state), Abstain("HARD_OBJECTION", claims))}
        return {**update, "revision": 1}

    def select(self, state: State, config: RunnableConfig) -> dict:
        ctx = self.context(dict(state))
        if ctx.decision:
            # a replay after the proposal reached the server: never send it again
            pending = ctx.decision["status"] == "pending_approval"
            return {
                "decision_id": str(ctx.decision["decision_id"]),
                "decision_digest": ctx.decision["proposal_digest"],
                "decision_expires_at": ctx.decision["expires_at"],
                "authority": "approval_required"
                if pending
                else "mandate_authorized"
                if ctx.decision["status"] in ("auto_authorized", "approved")
                else "research_only",
                "revision": 1,
            }
        findings: dict[str, dict] = {}
        metas: dict[str, dict] = {}
        event_ids = dict(state.get("event_ids", {}))
        deadline = state["deadline_at"]
        try:
            ranking, sizing = self.tools(ctx)
            planner: tuple[RoleOutput, dict] | None = None
            if "strategy_selector" in state["required_roles"]:
                output, meta = self.call(
                    ctx,
                    "strategy_selector",
                    config,
                    {"score": ranking.ranking_id},
                    {"ranking": ranking.model_dump(mode="json")},
                    deadline=deadline,
                )
                self.append(ctx, output, meta, config, event_ids)
                findings["strategy_selector"] = output.model_dump(mode="json")
                metas["strategy_selector"] = meta
            if "challenger" in state.get("findings", {}):
                self.append(
                    ctx,
                    RoleOutput.model_validate(state["findings"]["challenger"]),
                    state["event_meta"]["challenger"],
                    config,
                    event_ids,
                )
            if "portfolio_planner" in state["required_roles"]:
                planner = self.call(
                    ctx,
                    "portfolio_planner",
                    config,
                    {"size_preview": sizing.sizing_id},
                    {"sizing": sizing.model_dump(mode="json")},
                    deadline=deadline,
                )
                findings["portfolio_planner"] = planner[0].model_dump(mode="json")
                metas["portfolio_planner"] = planner[1]
            if self.gateway.clock() >= deadline:
                raise Abstain("DEADLINE", "research deadline passed before the proposal")
            proposal = self.proposal(ctx, ranking, sizing, state.get("findings", {}))
            if planner:
                self.append(ctx, *planner, config, event_ids)
            try:
                outcome = self.api.submit_proposal(
                    ctx.tenant_id, ctx.run_id, proposal, sizing.sizing_id, ranking.ranking_id
                )
            except ApiError as e:
                if e.status != 422:
                    raise
                # the server sends a terms mismatch as VALIDATION, "TERMS_MISMATCH: ..."
                mismatch = e.code == "VALIDATION" and e.message.startswith("TERMS_MISMATCH")
                code = (
                    "TERMS_INVALID"
                    if mismatch
                    else {"POLICY_REJECTED": "POLICY_REJECTED"}.get(e.code, "STALE_SNAPSHOT")
                )
                raise Abstain(code, e.message) from e
        except Abstain as e:
            return {
                "findings": findings,
                "event_meta": metas,
                "event_ids": event_ids,
                **self.abstain(dict(state), e),
            }
        return {
            "findings": findings,
            "event_meta": metas,
            "event_ids": event_ids,
            "ranking_id": ranking.ranking_id,
            "sizing_id": sizing.sizing_id,
            "decision_id": str(outcome.decision_id),
            "decision_digest": outcome.proposal_digest,
            "decision_expires_at": outcome.expires_at.isoformat(),
            "authority": outcome.authority,
            "revision": 1,
        }

    def proposal(
        self, ctx: RunContext, ranking: Ranking, sizing: SizingResult, findings: dict
    ) -> Proposal:
        """Terms come from the sizing tool, timing and exit policy from the run context."""
        selected = ranking.selected
        assert selected and selected.instrument_id and selected.strategy_version
        terms = ctx
        if terms.exit_policy is None:
            # the server reports the policy once a pair is selected: after `ctx` was read
            terms = self.api.get_run_context(ctx.tenant_id, ctx.run_id)
        if terms.exit_policy is None or terms.decision_ttl_s is None:
            raise Abstain("TERMS_INVALID", "the run has no exit policy or decision expiry")
        strategy = next(
            (s for s in ctx.snapshot.strategy_versions if s.id == selected.strategy_version),
            None,
        )
        if strategy is None or strategy.digest is None or selected.score_bp is None:
            raise Abstain("STALE_SNAPSHOT", "the selected strategy is not pinned in the snapshot")
        # Confirmed releases about the selected instrument, and nothing else: the server refuses
        # refs outside the pinned confirmed set (422), so with none the worker abstains here
        # instead of submitting what the news analyst cited.
        evidence = self.api.get_snapshot_evidence(ctx.tenant_id, ctx.snapshot.snapshot_id)
        refs = [
            e.ref
            for e in evidence
            if e.instrument_id == selected.instrument_id
            and e.category == "issuer_release"
            and e.syndicated_of is None
            and e.ref in ctx.snapshot.evidence_refs
            and e.known_at <= ctx.snapshot.as_of
        ]
        if not refs:
            raise Abstain("NO_ELIGIBLE_SCORE", "no confirmed evidence supports the selection")
        decided_at = ctx.snapshot.as_of
        runner = ranking.runner_up
        return Proposal(
            schema_version=1,
            run_id=ctx.run_id,
            account_id=ctx.account_id,
            environment=ctx.environment,
            mandate_id=ctx.mandate.mandate_id,
            mandate_revision=ctx.mandate.revision,
            policy_digest=ctx.mandate.policy_digest,
            instrument_id=selected.instrument_id,
            symbol=selected.instrument_id.rsplit(":", 1)[-1],
            side="buy",
            order_type="limit",
            quantity=sizing.quantity,
            limit_price=sizing.limit_price,
            stop_trigger=sizing.stop_trigger,
            fee_reserve=sizing.fee_reserve,
            cash_reservation=sizing.cash_reservation,
            planned_loss=sizing.planned_loss_at_stop,
            stress_exit_price=sizing.stress_exit_price,
            stress_loss=sizing.stress_loss,
            expected_model_cost=sizing.expected_model_cost,
            currency="USD",
            strategy_version=selected.strategy_version,
            strategy_digest=strategy.digest,
            snapshot_id=ctx.snapshot.snapshot_id,
            snapshot_digest=ctx.snapshot.digest,
            score_bp=Decimal(selected.score_bp),
            runner_up=RunnerUp.model_validate(
                {k: runner[k] for k in ("strategy_version", "instrument_id", "score_bp")}
            )
            if runner and runner.get("score_bp") is not None
            else None,
            evidence_refs=refs,
            decided_at=decided_at,
            expires_at=decided_at + timedelta(seconds=terms.decision_ttl_s),
            exit_policy=terms.exit_policy,
            variant=ctx.variant,
        )

    def authority(self, state: State) -> dict:
        if state["authority"] == "approval_required":
            resume = interrupt(
                {
                    "await": "run.resume",
                    "decision_id": state["decision_id"],
                    "digest": state["decision_digest"],
                    "expires_at": state["decision_expires_at"],
                }
            )
            if resume.get("disposition") != "approved":
                return {
                    "terminal_reason": str(resume.get("disposition") or "declined").upper(),
                    "revision": 1,
                }
        elif state["authority"] != "mandate_authorized":
            return {"terminal_reason": "RESEARCH_ONLY", "revision": 1}
        return {"revision": 1}

    def watch(self, state: State, config: RunnableConfig) -> dict:
        interrupt({"await": "run.watch"})
        ctx = self.context(dict(state))
        try:
            output, meta = self.call(ctx, "position_monitor", config)
        except Abstain as e:
            # an open position is supervised by Rust; a missing explanation abstains nothing
            log.warning("position monitor skipped for run %s: %s", ctx.run_id, e)
            return {"revision": 1}
        try:
            self.append(ctx, output, meta, config, {})
        except Abstain as e:
            log.warning("position monitor event refused for run %s: %s", ctx.run_id, e)
            return {"revision": 1}
        return {
            "findings": {"position_monitor": output.model_dump(mode="json")},
            "event_meta": {"position_monitor": meta},
            "revision": 1,
        }

    def review(self, state: State, config: RunnableConfig) -> dict:
        interrupt({"await": "run.review"})
        ctx = self.context(dict(state))
        try:
            output, meta = self.call(ctx, "outcome_reviewer", config)
        except Abstain as e:
            if e.reason_code in ("BUDGET_EXHAUSTED", "PROFILE_REVOKED"):
                log.warning("outcome review skipped for run %s: %s", ctx.run_id, e)
                return {"terminal_reason": e.reason_code, "revision": 1}
            raise  # transient: the job is retried and the receipt stays provisional
        try:
            self.append(ctx, output, meta, config, {})
        except Abstain as e:
            log.warning("outcome review event refused for run %s: %s", ctx.run_id, e)
            return {"terminal_reason": e.reason_code, "revision": 1}
        assert isinstance(output.output, ReviewOutput)
        self.api.submit_outcome_review(ctx.tenant_id, ctx.run_id, output.output.research_ticket)
        return {
            "findings": {"outcome_reviewer": output.model_dump(mode="json")},
            "event_meta": {"outcome_reviewer": meta},
            "revision": 1,
        }


def _tool_results(ranking: Ranking, sizing: SizingResult, scenario: dict) -> dict[str, str]:
    return {
        "score": ranking.ranking_id,
        "size_preview": sizing.sizing_id,
        "scenario": scenario["scenario_id"],
    }


def _total(first: dict, second: dict, key: str) -> int | None:
    values = [m[key] for m in (first, second) if m.get(key) is not None]
    return sum(values) if values else None


def _unless_terminal(node: str) -> Callable[[State], str]:
    def route(state: State) -> str:
        return END if state.get("terminal_reason") else node

    return route


def _fan_out(state: State) -> list[Send] | str:
    if state.get("terminal_reason"):
        return END
    sends = [
        Send(
            "collect",
            {
                "tenant_id": state["tenant_id"],
                "run_id": state["run_id"],
                "role": role,
                "deadline_at": state["deadline_at"],
            },
        )
        for role in COLLECT_ROLES
        if role in state["required_roles"]
    ]
    return sends or "challenge"


def _after_authority(state: State) -> str:
    # only the full team has a position monitor and an outcome reviewer
    if state.get("terminal_reason") or state["variant"] != "full_team":
        return END
    return "watch"


def build_graph(api: InternalApi, gateway: Gateway) -> StateGraph:
    nodes = Nodes(api, gateway)
    graph = StateGraph(State)
    graph.add_node("freeze", nodes.freeze)
    graph.add_node("plan", nodes.plan)
    graph.add_node("collect", nodes.collect)  # type: ignore[arg-type]
    graph.add_node("challenge", nodes.challenge)
    graph.add_node("select", nodes.select)
    graph.add_node("authority", nodes.authority)
    graph.add_node("watch", nodes.watch)
    graph.add_node("review", nodes.review)
    graph.add_edge(START, "freeze")
    graph.add_conditional_edges("freeze", _unless_terminal("plan"), ["plan", END])
    graph.add_conditional_edges("plan", _fan_out, ["collect", "challenge", END])
    graph.add_edge("collect", "challenge")
    graph.add_conditional_edges("challenge", _unless_terminal("select"), ["select", END])
    graph.add_conditional_edges("select", _unless_terminal("authority"), ["authority", END])
    graph.add_conditional_edges("authority", _after_authority, ["watch", END])
    graph.add_edge("watch", "review")
    graph.add_edge("review", END)
    return graph


def compiled(
    checkpointer: BaseCheckpointSaver[Any],
    api: InternalApi | None = None,
    gateway: Gateway | None = None,
) -> CompiledStateGraph:
    if api is None or gateway is None:
        settings = load_settings()
        api = api or InternalApi(settings.api_url, settings.service_token)
        gateway = gateway or Gateway(api, settings)
    return build_graph(api, gateway).compile(checkpointer=checkpointer)
