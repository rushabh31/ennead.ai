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
- provider `profile`/`live`: the coordinator's pinned model through `live.build_live_model`
  (Anthropic, or an OpenAI-compatible provider: openai, groq, openrouter, ollama, custom) inside
  `MeteredTurns`. It needs DESK_ALLOW_MODEL_EGRESS=1, a priced model (ollama is free), one pinned
  model for every role and a usable key and host. If any is missing the run stays on the fixed
  graph. Never exercised against a real provider.

Wakes and questions (all on the run's own team thread):
- A team question is posted to the desk (`askTeamQuestion`) and the thread stays paused; a person
  answers through the public API and a `run.answer` job resumes it (`answer_run`). No answer by
  the deadline: the server queues a timeout job and the safe default applies. Only an older
  server without the channel (404/405) gets the default at once. Entry approval still happens
  on the desk for a review-authority mandate.
- When the entry fills, `run.watch` wakes the position monitor once (`watch_run`): it holds or
  asks the desk to exit (`requestRunExit`). A retry after the wake finished does nothing. The Rust
  supervisor still protects and exits the position.
- `run.review` wakes the outcome reviewer (`review_run`); the text it writes with `write_review`
  is submitted as the research ticket, or None if it wrote none, so the receipt becomes final
  either way. A review never reuses a monitor wake: one still open (a question, or a worker that
  died inside it) is first finished on its safe defaults, then the reviewer runs. The ticket is
  submitted once; a retry re-submits the stored ticket and never runs the reviewer again.

Not built (disclosed, not hidden):
- A team run writes no role events and ignores DESK_FIXTURE_FAULTS; the fixture challenger never
  objects.
"""

import json
import logging
import os
import re
from typing import Any
from uuid import UUID

from langchain_core.runnables import RunnableConfig
from langgraph.checkpoint.base import BaseCheckpointSaver

from research_worker.api_client import ApiError, InternalApi
from research_worker.autonomy import live
from research_worker.autonomy.backend import ApiBackend
from research_worker.autonomy.runner import TeamOutcome, run_team, thread_id, waiting
from research_worker.autonomy.team import compiled_team
from research_worker.autonomy.turns import (
    ScriptedTurns,
    ToolCall,
    Turn,
    TurnModel,
)
from research_worker.config import Settings
from research_worker.gateway.registry import Gateway
from research_worker.models import ExitPolicy, RunContext

log = logging.getLogger(__name__)

FLAG = "DESK_AUTONOMOUS_TEAM"
DRILL = "DESK_TEAM_FIXTURE_OBJECTION"  # "hard": the fixture challenger raises a hard objection
EXIT_DRILL = "DESK_TEAM_FIXTURE_EXIT"  # "all": the fixture position monitor exits the position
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

    # a drill for tests and demos: the scripted challenger objects, so the run asks a person
    objection = os.environ.get(DRILL) == "hard"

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

    drill_exit = os.environ.get(EXIT_DRILL) == "all"

    def watch_position(messages: list[dict]) -> Turn:
        """Hold, or (drill) ask for the whole position to be sold. The model never runs."""
        pos = (tool_result(messages, "get_position") or {}).get("position")
        held = pos.get("quantity") if isinstance(pos, dict) else None
        if isinstance(held, str) and held.isdecimal():
            held = int(held)
        if not isinstance(held, int) or isinstance(held, bool) or held < 1:
            return call("position_monitor", 1, "note", text="No open position to manage.")
        if drill_exit:
            return call(
                "position_monitor",
                1,
                "request_exit",
                quantity=held,
                reason="Fixture drill: exit requested.",
            )
        return call(
            "position_monitor",
            1,
            "note",
            text=f"Holding {held} shares; the stop and the plan's exits stay in force.",
        )

    def monitor_done(messages: list[dict]) -> Turn:
        exited = tool_result(messages, "request_exit") is not None
        summary = (
            "Fixture drill: an exit for the whole position was requested."
            if exited
            else "Holding; the desk's stop and exits stay in force."
        )
        return call("position_monitor", 2, "finish", summary=summary)

    def review_trade(messages: list[dict]) -> Turn:
        """One deterministic sentence from what the reviewer read; no model, no lesson."""
        got = tool_result(messages, "get_position") or {}
        plan, pos = got.get("plan"), got.get("position")
        held = pos.get("quantity") if isinstance(pos, dict) else 0
        if not isinstance(held, int) or isinstance(held, bool):
            held = 0
        if isinstance(plan, dict) and plan.get("instrument_id"):
            what = f"{plan['instrument_id']} under {plan.get('strategy_version', 'the plan')}"
        else:
            what = "this run (no plan was recorded)"
        text = f"Reviewed {what}: {held} shares held now; the desk's stop and exits ran the trade."
        return call("outcome_reviewer", 1, "write_review", text=text)

    return {
        "outcome_reviewer": [call("outcome_reviewer", 0, "get_position"), review_trade],
        "position_monitor": [
            call("position_monitor", 0, "get_position"),
            watch_position,
            monitor_done,
        ],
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
                summary=(
                    "Fixture drill: a hard objection was requested for this run."
                    if objection
                    else "Fixture challenger: no model ran, so no objection was raised."
                ),
                severity="hard" if objection else "none",
            ),
        ],
    }


# --- a real model --------------------------------------------------------------------------


ANTHROPIC_HOST = "api.anthropic.com"


def key_may_go_to(endpoint: str, provider: str = "anthropic") -> bool:
    """The key goes to the provider's own host over https, or to a local test host. Nowhere else."""
    return live.key_may_go_to(endpoint, provider)


def live_model(
    api: InternalApi, gateway: Gateway, settings: Settings, ctx: RunContext, lease_epoch: int
) -> TurnModel | None:
    """The team's pinned model for any supported provider, metered; see `live.build_live_model`."""
    return live.build_live_model(api, gateway, settings, ctx, lease_epoch)


# --- entry point ---------------------------------------------------------------------------


def _no_deadline() -> float:
    return 0.0


def owns(checkpointer: BaseCheckpointSaver, ctx: RunContext) -> bool:
    """True when the team has a thread for this run."""
    cfg: RunnableConfig = {"configurable": {"thread_id": thread_id(ctx)}}
    return checkpointer.get_tuple(cfg) is not None


def _wake_of(values: dict[str, Any]) -> str | None:
    """Which wake the thread is on: "watch" (position monitor), "review" (outcome reviewer), or
    None (the entry run's own team)."""
    frames = values.get("frames") or []
    role = frames[0].get("role") if frames else None
    return {"position_monitor": "watch", "outcome_reviewer": "review"}.get(str(role))


def _submit_review(api: InternalApi, ctx: RunContext, ticket: str | None) -> None:
    """Record the outcome review. The ticket is the reviewer's text (data); None is an empty
    review, which still lets the receipt become final. Only a 422 is dropped: the rest retry."""
    try:
        api.submit_outcome_review(ctx.tenant_id, ctx.run_id, ticket)
    except ApiError as e:
        if e.status != 422:
            raise
        log.warning("run %s: the desk refused the outcome review: %s", ctx.run_id, e)


def review_run(
    api: InternalApi,
    gateway: Gateway,
    settings: Settings,
    checkpointer: BaseCheckpointSaver,
    tenant_id: UUID,
    run_id: UUID,
    lease_epoch: int,
) -> bool:
    """`run.review` for a run the team researched: wake the outcome reviewer on the team thread
    and submit what it wrote as the research ticket (None if it wrote nothing, or no model could
    be built: the receipt must still become final). False: not a team run. A retry after the wake
    finished re-submits the stored ticket and never runs the reviewer again. A person's answer
    to a question the reviewer asked resumes it in `answer_run`, which then submits."""
    cfg: RunnableConfig = {"configurable": {"thread_id": f"{run_id}:team"}}
    if checkpointer.get_tuple(cfg) is None:
        return False
    ctx = api.get_run_context(tenant_id, run_id)
    backend, model, clock = _setup(api, gateway, settings, ctx, lease_epoch)
    reader = compiled_team(model or ScriptedTurns({}), backend, checkpointer)
    saved = reader.get_state(cfg)
    wake = _wake_of(saved.values)
    ticket: str | None = None
    if wake == "review" and not saved.next:
        ticket = saved.values.get("review_ticket")  # the wake finished; only the submit failed
    elif model is None:
        log.warning("run %s: no model for the outcome reviewer; recording an empty review", run_id)
    else:
        if wake == "watch" and saved.next:
            # the monitor's wake is unfinished (a question open, or the worker died inside it).
            # The position is closed, so its questions are moot: finish it on their defaults.
            # Its frames are never the review; the reviewer starts only after it has ended.
            _finish_watch(api, gateway, ctx, model, checkpointer, backend, clock)
        out = run_team(
            api, gateway, ctx, model, checkpointer, backend=backend, clock=clock, reviewing=True
        )
        out = _drive(api, gateway, ctx, model, checkpointer, backend, clock, out, reviewing=True)
        if out.status == "awaiting_human":
            log.info("run %s: the reviewer is waiting for a person", run_id)
            return True
        ticket = out.ticket
    _submit_review(api, ctx, ticket)
    return True


def _finish_watch(
    api: InternalApi,
    gateway: Gateway,
    ctx: RunContext,
    model: TurnModel,
    checkpointer: BaseCheckpointSaver,
    backend: ApiBackend,
    clock: Any,
) -> None:
    """Run an unfinished position-monitor wake to its end, answering every question it asks with
    its safe default (a timeout). Nothing is posted to the desk: the position is already closed."""
    out = run_team(
        api, gateway, ctx, model, checkpointer, backend=backend, clock=clock, watching=True
    )
    asked = 0
    while out.status == "awaiting_human" and out.question is not None:
        asked += 1
        if asked > MAX_QUESTIONS:
            raise RuntimeError(f"run {ctx.run_id} asked more than {MAX_QUESTIONS} questions")
        reply = {"timed_out": True, "question_id": out.question.get("question_id")}
        out = run_team(
            api,
            gateway,
            ctx,
            model,
            checkpointer,
            answer=reply,
            backend=backend,
            clock=clock,
            watching=True,
        )
    log.info("run %s: the monitor's wake ended %s before the review", ctx.run_id, out.reason)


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
    watching: bool = False,
    reviewing: bool = False,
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
            watching=watching,
            reviewing=reviewing,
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


def watch_run(
    api: InternalApi,
    gateway: Gateway,
    settings: Settings,
    checkpointer: BaseCheckpointSaver,
    tenant_id: UUID,
    run_id: UUID,
    lease_epoch: int,
) -> bool:
    """`run.watch`: wake the position monitor on the run's team thread and run it to its end.
    False: the run has no team thread (the fixed graph's job). A team run is decided by its
    thread, not by the flag, like `run.review`. A server fault raises so the job retries and
    resumes the wake; the desk's own refusals of an exit are shown to the monitor instead."""
    cfg: RunnableConfig = {"configurable": {"thread_id": f"{run_id}:team"}}
    if checkpointer.get_tuple(cfg) is None:
        return False
    ctx = api.get_run_context(tenant_id, run_id)
    backend, model, clock = _setup(api, gateway, settings, ctx, lease_epoch)
    saved = compiled_team(model or ScriptedTurns({}), backend, checkpointer).get_state(cfg)
    wake = _wake_of(saved.values)
    if wake == "review" or (wake == "watch" and not saved.next):
        # a retry after the wake finished (or after the review took the thread): it must not run
        # the monitor again, which would pay twice and could decide differently
        log.info("run %s: the position monitor already ran; nothing to do", run_id)
        return True
    if model is None:
        # the wake must not be lost: fail the job so it is retried
        raise RuntimeError(f"run {run_id}: no model to wake the position monitor with")
    out = run_team(
        api, gateway, ctx, model, checkpointer, backend=backend, clock=clock, watching=True
    )
    out = _drive(api, gateway, ctx, model, checkpointer, backend, clock, out, watching=True)
    log.info("run %s: position monitor ended %s (%s)", run_id, out.status, out.reason)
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
    has no team thread. A reply for another question re-drives the thread from its checkpoint (a
    retry after a partial failure), so a pending question is posted and an ended run is abstained."""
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
    saved = graph.get_state(cfg)
    wake = _wake_of(saved.values)
    flags: dict[str, Any] = {"watching": wake == "watch", "reviewing": wake == "review"}
    pending = waiting(graph, cfg)
    if pending is None and wake is not None and not saved.next:
        # a finished wake: nothing to resume. A review whose submit failed is submitted again,
        # but only for a question the reviewer itself asked: a late answer to a monitor question
        # (moot once the review began) must not submit a second time.
        own = {q.get("question_id") for q in saved.values.get("questions") or []}
        if wake == "review" and qid in own:
            _submit_review(api, ctx, saved.values.get("review_ticket"))
        return True
    if pending is None or pending.get("question_id") != qid:
        # Not the question this job is about. Do not drop the job: an earlier attempt may have
        # resumed the thread and then failed (a second question never posted, an abstain that
        # never reached the desk). Re-drive from the checkpoint; posting is idempotent.
        log.info("run %s: reply for %s is not the pending question; re-driving", run_id, qid)
        if pending is None:
            out = run_team(
                api, gateway, ctx, model, checkpointer, backend=backend, clock=clock, **flags
            )
        else:
            out = TeamOutcome("awaiting_human", question=pending)
    else:
        # The desk is the record of what the person said. This job only says "look now": it is
        # the question's timeout job, released early when a person answers (a run's jobs run in
        # order, so a separate answer job would wait behind it until the deadline).
        stored = _post(api, ctx, pending)
        if stored is None:
            # an older server without the channel: no answer is trusted, the default applies
            stored = {"status": "answered", "timed_out": True}
        if stored.get("status") != "answered":
            raise RuntimeError(f"run {run_id}: question {qid} is still open; retrying later")
        if stored.get("timed_out") or "answer" not in stored:
            reply: dict[str, Any] = {"timed_out": True, "question_id": qid}
        else:
            reply = {"answer": stored["answer"], "question_id": qid}
        out = run_team(
            api,
            gateway,
            ctx,
            model,
            checkpointer,
            answer=reply,
            backend=backend,
            clock=clock,
            **flags,
        )
    out = _drive(api, gateway, ctx, model, checkpointer, backend, clock, out, **flags)
    if wake == "review" and out.status != "awaiting_human":
        _submit_review(api, ctx, out.ticket)
    log.info("run %s: autonomous team ended %s (%s)", run_id, out.status, out.reason)
    return True
