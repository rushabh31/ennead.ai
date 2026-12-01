"""Hand a research run to the autonomous team, from the job dispatcher.

Opt-in and paper only. With `DESK_AUTONOMOUS_TEAM=enabled` on the research worker, a `run.start`
job for a run that is (a) in the paper book, (b) the `full_team` variant and (c) a fixture run is
researched by the team in `team.py` instead of the fixed graph. Every other run, and every run
when the flag is unset, stays on the fixed graph, unchanged. A live-book run is never eligible:
agents cannot route real money here, whatever the live gate says.

What the team may do is unchanged by this wiring: it proposes through `submitProposal` with
Rust's own terms (see `backend.py`) or abstains. Approval, execution, supervision and booking
stay with the desk. No new contract, table or endpoint is involved.

Model:
- provider `fixture` (the default): a deterministic scripted desk (`fixture_script`). It makes no
  model call and costs nothing. It follows the team's fixed order: score, confirm the issuer
  release, size the top pair, have the challenger review, propose the sized plan or abstain.
- provider `profile`/`live`: the coordinator's pinned Anthropic profile through `AnthropicTurns`
  inside `MeteredTurns`. It needs DESK_ALLOW_MODEL_EGRESS=1, a priced model and a key. If any is
  missing the run stays on the fixed graph. Never exercised against the real provider.

Not built yet (disclosed, not hidden):
- A team question is posted to the desk (`askTeamQuestion`) and the thread stays paused; a person
  answers through the public API and a `run.answer` job resumes it (`answer_run`). No answer by
  the deadline: the server queues a timeout job and the safe default applies. Only an older
  server without the channel (404/405) gets the default at once. Entry approval still happens
  on the desk for a review-authority mandate.
- After the proposal the position monitor and outcome reviewer agents do not run. The Rust
  supervisor still protects and exits the position. `run.review` records the outcome review with
  no research ticket (`review_run`), so the receipt becomes final.
- A team run writes no role events and ignores DESK_FIXTURE_FAULTS; the fixture challenger never
  objects.
"""

import json
import logging
import os
import re
from decimal import Decimal
from typing import Any
from uuid import UUID

import httpx
from langchain_core.runnables import RunnableConfig
from langgraph.checkpoint.base import BaseCheckpointSaver

from research_worker.api_client import ApiError, InternalApi
from research_worker.autonomy.backend import ApiBackend
from research_worker.autonomy.metered import MeteredTurns
from research_worker.autonomy.runner import TeamOutcome, run_team, thread_id, waiting
from research_worker.autonomy.team import compiled_team
from research_worker.autonomy.turns import (
    EGRESS_ENV,
    AnthropicTurns,
    EgressDisabled,
    ScriptedTurns,
    ToolCall,
    Turn,
    TurnModel,
)
from research_worker.config import Settings
from research_worker.gateway.providers import LOCAL_HOSTS
from research_worker.gateway.registry import Gateway
from research_worker.models import ExitPolicy, ModelProfile, RunContext

log = logging.getLogger(__name__)

FLAG = "DESK_AUTONOMOUS_TEAM"
MAX_QUESTIONS = 8  # questions answered at once in one job; a run cannot ask forever


def enabled() -> bool:
    return os.environ.get(FLAG) == "enabled"


def eligible(ctx: RunContext) -> bool:
    """Paper book, full team, fixture session. Anything else stays on the fixed graph."""
    return (
        ctx.environment == "paper"
        and ctx.variant == "full_team"
        and ctx.fixture is not None
        and ctx.run_source != "market"
        and not ctx.is_market
    )


# --- the fixture desk: no model, no cost ---------------------------------------------------


def call(agent: str, step: int, tool: str, /, **args: Any) -> Turn:
    return Turn(tool_calls=[ToolCall(id=f"fx-{agent}-{step}", name=tool, args=args)])


def tool_result(messages: list[dict], name: str) -> dict[str, Any] | None:
    """The latest result of a tool in an agent's own messages; None if it failed or never ran."""
    for m in reversed(messages):
        if m.get("role") == "tool" and m.get("name") == name:
            try:
                out = json.loads(m["content"])
            except (ValueError, TypeError):
                return None
            return None if not isinstance(out, dict) or "error" in out else out
    return None


def plan_args(
    inst: str, strat: str, sized: dict[str, Any], policy: ExitPolicy, refs: list[str]
) -> dict[str, Any] | None:
    """The sized terms and the strategy's exit policy, as a Trade Plan. None if they cannot fit."""
    qty = int(sized["max_quantity"])
    first = policy.scale_out
    if first.quantity > qty:
        return None
    targets = [{"price": str(first.trigger_close_gte), "quantity": first.quantity}]
    if policy.final_target is not None:
        if qty - first.quantity < 1:
            return None
        targets.append(
            {
                "price": str(policy.final_target.trigger_close_gte),
                "quantity": qty - first.quantity,
            }
        )
    return {
        "instrument_id": inst,
        "strategy_version": strat,
        "thesis": "Top-ranked pair with a confirmed issuer release; sized by the mandate.",
        "entry_limit": sized["limit_price"],
        "quantity": qty,
        "stop": sized["stop_floor"],
        "targets": targets,
        "trailing_exit": str(policy.trailing_exit.trigger_close_lte),
        "time_stop_bar": policy.time_stop_bar,
        "invalidation": ["The issuer corrects or retracts the release"],
        "evidence_refs": refs,
        "reason": "Top-ranked pair at the sized terms.",
    }


def fixture_script(backend: ApiBackend) -> dict[str, list[Any]]:
    """A deterministic desk. Each turn is a pure function of the agent's own messages, so a
    resumed run takes the same steps."""

    def top(messages: list[dict]) -> tuple[str, str] | None:
        scored = tool_result(messages, "screen_and_score")
        pair = (scored or {}).get("top")
        if not pair or "|" not in pair:
            return None
        inst, strat = pair.split("|", 1)
        return inst, strat

    def nothing(step: int, why: str) -> Turn:
        return call("coordinator", step, "abstain", reason_code="NO_ELIGIBLE_SCORE", message=why)

    def confirm(messages: list[dict]) -> Turn:
        pair = top(messages)
        if pair is None:
            return nothing(1, "No candidate passed the screen.")
        task = f"Confirm the issuer release for {pair[0]} and list its evidence refs."
        return call("coordinator", 1, "delegate", role="news_analyst", task=task)

    def size(messages: list[dict]) -> Turn:
        pair = top(messages)
        if pair is None:
            return nothing(2, "No candidate passed the screen.")
        return call(
            "coordinator", 2, "size_preview", instrument_id=pair[0], strategy_version=pair[1]
        )

    def challenge(messages: list[dict]) -> Turn:
        if tool_result(messages, "size_preview") is None:
            return nothing(3, "The mandate allows no position in the top pair.")
        return call("coordinator", 3, "delegate", role="challenger", task="Attack this trade.")

    def propose(messages: list[dict], step: int = 4) -> Turn:
        pair, sized = top(messages), tool_result(messages, "size_preview")
        report = json.dumps([m.get("content") for m in messages if m.get("name") == "delegate"])
        found = re.search(r"refs: ([^<\\\"]*)", report)
        refs = [r.strip() for r in found.group(1).split(",") if r.strip()] if found else []
        if pair is None or sized is None or not refs:
            return nothing(step, "No confirmed issuer release or no sized terms for the top pair.")
        args = plan_args(pair[0], pair[1], sized, backend.exit_policy(), refs)
        if args is None:
            return nothing(step, "The sized quantity cannot carry the strategy's exits.")
        return call("coordinator", step, "propose_plan", **args)

    def propose_again(messages: list[dict]) -> Turn:
        """After a person approved a gate (an override) the same plan is proposed once more."""
        return propose(messages, 5)

    def releases(messages: list[dict]) -> Turn:
        task = str(messages[1]["content"]) if len(messages) > 1 else ""
        named = re.search(r"release for (\S+) and list", task)
        inst = named.group(1) if named else None
        items = (tool_result(messages, "read_evidence") or {}).get("evidence", [])
        refs = [
            i["ref"]
            for i in items
            if i.get("category") == "issuer_release" and i.get("instrument_id") == inst
        ]
        summary = f"Issuer release refs: {', '.join(refs)}" if refs else "No issuer release found."
        return call("news_analyst", 1, "finish", summary=summary)

    return {
        "coordinator": [
            call("coordinator", 0, "screen_and_score"),
            confirm,
            size,
            challenge,
            propose,
            propose_again,
            nothing(6, "The plan was not accepted."),
        ],
        "news_analyst": [call("news_analyst", 0, "read_evidence"), releases],
        "challenger": [
            call("challenger", 0, "read_evidence"),
            call(
                "challenger",
                1,
                "finish",
                summary="Fixture challenger: no model ran, so no objection was raised.",
                severity="none",
            ),
        ],
    }


# --- a real model --------------------------------------------------------------------------


ANTHROPIC_HOST = "api.anthropic.com"


def key_may_go_to(endpoint: str) -> bool:
    """The key goes to Anthropic's own host over https, or to a local test host. Nowhere else."""
    try:
        url = httpx.URL(endpoint)
    except httpx.InvalidURL:
        return False
    if url.host in LOCAL_HOSTS:
        return True
    return url.host == ANTHROPIC_HOST and url.scheme == "https"


def live_model(
    api: InternalApi, gateway: Gateway, settings: Settings, ctx: RunContext, lease_epoch: int
) -> TurnModel | None:
    """One pinned Anthropic model for the whole team, metered. None (the fixed graph runs
    instead) unless every condition holds; nothing is fetched before the egress gate."""
    if settings.provider == "fixture" or os.environ.get(EGRESS_ENV) != "1":
        return None
    profiles: dict[str, ModelProfile] = {str(p.role): p for p in ctx.profiles}
    head = profiles.get("coordinator")
    if head is None or head.provider != "anthropic":
        return None
    # one model serves every role, so usage is recorded against the model that was called
    if any((p.provider, p.model_ref) != (head.provider, head.model_ref) for p in profiles.values()):
        log.warning("run %s: roles pin different models; the team needs one", ctx.run_id)
        return None
    tariff = gateway._tariff(head)
    if tariff is None:
        return None
    try:
        credential = api.get_provider_credential(ctx.tenant_id, head.provider_id)
    except ApiError as e:
        log.warning("run %s: no credential for the team model (%s)", ctx.run_id, e)
        return None
    endpoint = credential.endpoint or f"https://{ANTHROPIC_HOST}"
    if not credential.key or not key_may_go_to(endpoint):
        log.warning("run %s: the team model's key or endpoint is not usable", ctx.run_id)
        return None
    try:
        inner = AnthropicTurns(
            head.model_ref,
            credential.key,
            tariff=tariff,
            per_call_cap=Decimal(ctx.mandate.per_call_model_cap),
            endpoint=endpoint,
            provider="live",
        )
    except (EgressDisabled, ValueError) as e:
        log.warning("run %s: no live team model (%s)", ctx.run_id, e)
        return None

    def lookup(role: str) -> ModelProfile:
        return profiles[role]

    return MeteredTurns(inner, api, ctx, lookup, lease_epoch=lease_epoch)


# --- entry point ---------------------------------------------------------------------------


def _no_deadline() -> float:
    return 0.0


def owns(checkpointer: BaseCheckpointSaver, ctx: RunContext) -> bool:
    """True when the team has a thread for this run."""
    cfg: RunnableConfig = {"configurable": {"thread_id": thread_id(ctx)}}
    return checkpointer.get_tuple(cfg) is not None


def review_run(
    api: InternalApi, checkpointer: BaseCheckpointSaver, tenant_id: UUID, run_id: UUID
) -> bool:
    """`run.review` for a run the team researched: record the outcome review (no research ticket;
    the reviewer agent is not built yet) so the receipt can become final. False: not a team run."""
    cfg: RunnableConfig = {"configurable": {"thread_id": f"{run_id}:team"}}
    if checkpointer.get_tuple(cfg) is None:
        return False
    api.submit_outcome_review(tenant_id, run_id, None)
    return True


def _setup(
    api: InternalApi,
    gateway: Gateway,
    settings: Settings,
    ctx: RunContext,
    lease_epoch: int,
) -> tuple[ApiBackend, TurnModel | None, Any]:
    backend = ApiBackend(api, gateway, ctx)
    model: TurnModel | None
    clock = None
    if settings.provider == "fixture":
        model = ScriptedTurns(fixture_script(backend))
        clock = _no_deadline  # a scripted desk is not on the wall clock: retries stay identical
    else:
        model = live_model(api, gateway, settings, ctx, lease_epoch)
    return backend, model, clock


def _reply(question_id: Any, stored: dict[str, Any] | None) -> dict[str, Any]:
    """The resume value for a question: the stored answer, or a timeout (the safe default)."""
    if (
        stored
        and stored.get("status") == "answered"
        and not stored.get("timed_out")
        and stored.get("answer") is not None
    ):
        return {"answer": stored["answer"], "question_id": question_id}
    return {"timed_out": True, "question_id": question_id}


def _post(api: InternalApi, ctx: RunContext, question: dict[str, Any]) -> dict[str, Any] | None:
    """Put the question on the desk. None: the server has no question channel (404/405)."""
    body = {
        k: question[k]
        for k in ("question_id", "kind", "question", "options", "default", "deadline_s")
    }
    if question.get("plan_digest") is not None:
        body["plan_digest"] = question["plan_digest"]
    try:
        return api.ask_team_question(ctx.tenant_id, ctx.run_id, body)
    except ApiError as e:
        if e.status not in (404, 405):
            raise
        log.warning(
            "run %s: the server has no team question channel (%s); applying the default %r",
            ctx.run_id,
            e,
            question.get("default"),
        )
        return None


def _drive(
    api: InternalApi,
    gateway: Gateway,
    ctx: RunContext,
    model: TurnModel,
    checkpointer: BaseCheckpointSaver,
    backend: ApiBackend,
    clock: Any,
    out: TeamOutcome,
) -> TeamOutcome:
    """Post each question the team pauses on. A question that is already answered (or has no
    channel) resumes the team at once; an open one ends the job and the thread stays paused."""
    asked = 0
    while out.status == "awaiting_human" and out.question is not None:
        asked += 1
        if asked > MAX_QUESTIONS:
            raise RuntimeError(f"run {ctx.run_id} asked more than {MAX_QUESTIONS} questions")
        qid = out.question.get("question_id")
        stored = _post(api, ctx, out.question)
        if stored is not None and stored.get("status") != "answered":
            log.info("run %s: waiting for a person to answer %s", ctx.run_id, qid)
            return out
        out = run_team(
            api,
            gateway,
            ctx,
            model,
            checkpointer,
            answer=_reply(qid, stored),
            backend=backend,
            clock=clock,
        )
    return out


def start_run(
    api: InternalApi,
    gateway: Gateway,
    settings: Settings,
    checkpointer: BaseCheckpointSaver,
    tenant_id: UUID,
    run_id: UUID,
    lease_epoch: int,
) -> bool:
    """Run the team for this run. False means: not ours, leave it to the fixed graph."""
    if not enabled():
        return False
    ctx = api.get_run_context(tenant_id, run_id)
    if not eligible(ctx):
        return False
    # a decision the team did not make belongs to the fixed graph: never touch that run
    if ctx.decision is not None and not owns(checkpointer, ctx):
        return False
    backend, model, clock = _setup(api, gateway, settings, ctx, lease_epoch)
    if model is None:
        return False
    out: TeamOutcome = run_team(
        api, gateway, ctx, model, checkpointer, backend=backend, clock=clock
    )
    out = _drive(api, gateway, ctx, model, checkpointer, backend, clock, out)
    log.info("run %s: autonomous team ended %s (%s)", ctx.run_id, out.status, out.reason)
    return True


def answer_run(
    api: InternalApi,
    gateway: Gateway,
    settings: Settings,
    checkpointer: BaseCheckpointSaver,
    tenant_id: UUID,
    run_id: UUID,
    lease_epoch: int,
    payload: dict[str, Any],
) -> bool:
    """`run.answer`: resume the paused team with a person's answer, or the timeout. False: the run
    has no team thread. A reply that is not for the pending question is a no-op."""
    ctx = api.get_run_context(tenant_id, run_id)
    if not owns(checkpointer, ctx):
        return False
    qid = payload.get("question_id")
    backend, model, clock = _setup(api, gateway, settings, ctx, lease_epoch)
    if model is None:
        # the answer must not be lost: fail the job so it is retried
        raise RuntimeError(f"run {run_id}: no model to resume the team with")
    cfg: RunnableConfig = {"configurable": {"thread_id": thread_id(ctx)}}
    graph = compiled_team(model, backend, checkpointer, **({"clock": clock} if clock else {}))
    pending = waiting(graph, cfg)
    if pending is None or pending.get("question_id") != qid:
        log.info("run %s: ignored a reply for %s (not the pending question)", run_id, qid)
        return True
    if payload.get("timed_out") or "answer" not in payload:
        reply: dict[str, Any] = {"timed_out": True, "question_id": qid}
    else:
        reply = {"answer": payload["answer"], "question_id": qid}
    out = run_team(
        api, gateway, ctx, model, checkpointer, answer=reply, backend=backend, clock=clock
    )
    out = _drive(api, gateway, ctx, model, checkpointer, backend, clock, out)
    log.info("run %s: autonomous team ended %s (%s)", run_id, out.status, out.reason)
    return True
