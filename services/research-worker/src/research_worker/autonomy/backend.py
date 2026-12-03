"""What the team's tools can reach. Every effect crosses this interface, and nothing else.

`ApiBackend` maps research and entry onto today's `/internal/v1` operations. Position reads and exit requests
use `getRunContext` and `requestRunExit`; revising a plan and recording a lesson need endpoints
that do not exist yet and raise `NotAvailable`, which the tool tells the agent.
"""

from decimal import Decimal
from typing import Any, Protocol

from research_worker.api_client import ApiError, InternalApi
from research_worker.autonomy.plan import Envelope, TradePlan
from research_worker.gateway.fixture import load_session
from research_worker.gateway.registry import Gateway
from research_worker.models import ExitPolicy, Proposal, Ranking, RunContext, SizingResult


class PlanRefused(RuntimeError):
    """The backend will not submit this plan; the message tells the agent why.

    FROZEN INTERFACE: tools.py catches PlanRefused (and its subclass NotAvailable), ApiError
    and Abstain from any backend call and returns them to the agent as a tool failure."""


class NotAvailable(PlanRefused):
    """The server has no endpoint for this yet."""


class DeskBackend(Protocol):
    def evidence(self) -> list[dict[str, Any]]:
        """Each item: ref, headline, category, publisher, known_at, instrument_id, syndicated_of."""
        ...

    def features(self, instrument_id: str) -> dict[str, Any]: ...
    def score(self) -> Ranking: ...
    def size(self, instrument_id: str, strategy_version: str) -> SizingResult: ...
    def exit_policy(self) -> ExitPolicy:
        """The strategy's exit policy a plan must carry. Raises PlanRefused if unreadable."""
        ...

    def scenario(
        self, instrument_id: str, strategy_version: str, quantity: int, exit_price: str
    ) -> dict[str, Any]: ...
    def submit_plan(self, plan: TradePlan, envelope: Envelope) -> dict[str, Any]:
        """Submit an entry plan that already passed `envelope.check_entry`. Uses only facts in
        the (checkpointed) envelope, never in-memory state. Raises PlanRefused."""
        ...

    def revise_plan(self, old: TradePlan, new: TradePlan) -> dict[str, Any]: ...
    def position(self) -> dict[str, Any] | None: ...
    def current_bar(self) -> int:
        """The run clock's current bar (sim time), which a plan's time limit is judged against."""
        ...

    def request_exit(self, quantity: int, reason: str) -> dict[str, Any]: ...
    def record_lesson(self, text: str) -> dict[str, Any]: ...


class ApiBackend:
    """Today's internal API. The server accepts only its own recomputed terms, so the proposal is
    the fixed graph's builder applied to Rust's ranking and sizing from the envelope, and a plan
    that differs from those terms is refused here rather than sent."""

    def __init__(self, api: InternalApi, gateway: Gateway, ctx: RunContext):
        self.api, self.gateway, self.ctx = api, gateway, ctx

    def evidence(self) -> list[dict[str, Any]]:
        items = self.api.get_snapshot_evidence(self.ctx.tenant_id, self.ctx.snapshot.snapshot_id)
        return [
            {
                "ref": e.ref,
                "headline": e.headline,
                "category": e.category,
                "publisher": e.publisher,
                "known_at": e.known_at.isoformat(),
                "instrument_id": e.instrument_id,
                "syndicated_of": e.syndicated_of,
            }
            for e in items
            if e.ref in self.ctx.snapshot.evidence_refs
        ]

    def features(self, instrument_id: str) -> dict[str, Any]:
        fs = self.api.get_snapshot_features(
            self.ctx.tenant_id, self.ctx.snapshot.snapshot_id, instrument_id
        )
        return fs.model_dump(mode="json")

    def score(self) -> Ranking:
        return self.api.score_run(self.ctx.tenant_id, self.ctx.run_id)

    def size(self, instrument_id: str, strategy_version: str) -> SizingResult:
        return self.api.size_preview(
            self.ctx.tenant_id, self.ctx.run_id, instrument_id, strategy_version
        )

    def scenario(
        self, instrument_id: str, strategy_version: str, quantity: int, exit_price: str
    ) -> dict[str, Any]:
        return self.api.evaluate_scenario(
            self.ctx.tenant_id,
            self.ctx.run_id,
            instrument_id,
            strategy_version,
            quantity,
            Decimal(exit_price),
        )

    def submit_plan(self, plan: TradePlan, envelope: Envelope) -> dict[str, Any]:
        from research_worker.graph.build import Nodes

        ranking, sizing = self._rebuild(plan, envelope)
        self._check_terms(plan, envelope, sizing)
        base = Nodes(self.api, self.gateway).proposal(self.ctx, ranking, sizing, {})
        # only the cited evidence differs from the fixed graph's proposal; every money term,
        # the pair and the exit policy are Rust's, untouched
        proposal = Proposal.model_validate(
            base.model_copy(update={"evidence_refs": list(plan.evidence_refs)}).model_dump()
        )
        outcome = self.api.submit_proposal(
            self.ctx.tenant_id, self.ctx.run_id, proposal, sizing.sizing_id, ranking.ranking_id
        )
        return {
            "decision_id": str(outcome.decision_id),
            "authority": outcome.authority,
            "expires_at": outcome.expires_at.isoformat(),
            # a 201 can still be a refusal (T1 abstained the run): the tool reads these
            "status": outcome.status,
            "run_status": outcome.run_status,
            "gate_message": outcome.gate_message,
        }

    @staticmethod
    def _rebuild(plan: TradePlan, envelope: Envelope) -> tuple[Ranking, SizingResult]:
        """Rust's ranking and sizing exactly as the envelope recorded them (survives a resume)."""
        if envelope.ranking is None or envelope.ranking_id is None:
            raise PlanRefused("Score the candidates with screen_and_score before proposing.")
        if envelope.top is None:
            raise PlanRefused(
                "The server selected no pair, so there is nothing the desk can propose."
            )
        raw = envelope.sized.get(plan.key())
        if raw is None:
            raise PlanRefused("Size this pair with size_preview before proposing.")
        try:
            return Ranking.model_validate(envelope.ranking), SizingResult.model_validate(raw)
        except ValueError as e:
            raise PlanRefused(f"The recorded ranking or sizing is unreadable: {e}") from e

    def _check_terms(self, plan: TradePlan, envelope: Envelope, sizing: SizingResult) -> None:
        bad: list[str] = []
        if plan.key() != envelope.top:
            bad.append(f"pair {plan.key()} is not the top-ranked pair {envelope.top}")
        if plan.quantity != sizing.quantity:
            bad.append(f"quantity {plan.quantity} is not the sized quantity {sizing.quantity}")
        if plan.entry_limit != Decimal(sizing.limit_price):
            bad.append(
                f"entry limit {plan.entry_limit} is not the sized limit {sizing.limit_price}"
            )
        if plan.stop != Decimal(sizing.stop_trigger):
            bad.append(f"stop {plan.stop} is not the sized stop {sizing.stop_trigger}")
        # the same source Nodes.proposal submits: the server's policy, else the fixture's
        manifest = self.ctx.exit_policy or self._manifest_exit_policy()
        if plan.exit_policy() != manifest:
            final = (
                f", final target {manifest.final_target.trigger_close_gte}"
                if manifest.final_target is not None
                else ""
            )
            bad.append(
                "exit terms (target, trailing exit, time limit) differ from the strategy's exit "
                f"policy: scale-out {manifest.scale_out.trigger_close_gte} x "
                f"{manifest.scale_out.quantity}{final}, trailing "
                f"{manifest.trailing_exit.trigger_close_lte}, time stop bar "
                f"{manifest.time_stop_bar}"
            )
        unknown = [r for r in plan.evidence_refs if r not in envelope.evidence]
        if unknown:
            bad.append(f"cited evidence was never read: {', '.join(unknown)}")
        if bad:
            raise PlanRefused(
                "Plan refused: "
                + "; ".join(bad)
                + ". Until the server can re-size, the desk can only propose the top-ranked pair "
                "with its sized terms and the strategy's exit policy."
            )

    def exit_policy(self) -> ExitPolicy:
        """The exit policy a plan must carry: the server's, as `_check_terms` reads it."""
        return self.ctx.exit_policy or self._manifest_exit_policy()

    def _manifest_exit_policy(self) -> ExitPolicy:
        if self.ctx.fixture is None:
            raise PlanRefused("A Market run has no fixture exit policy to read.")
        try:
            session = load_session(self.gateway.settings.fixtures_dir, self.ctx.fixture)
            return ExitPolicy.model_validate(session["exit_policy"])
        except (OSError, KeyError, ValueError) as e:
            raise PlanRefused(f"The strategy's exit policy could not be read: {e}") from e

    def revise_plan(self, old: TradePlan, new: TradePlan) -> dict[str, Any]:
        raise NotAvailable("plan revisions need the v2 revise-plan endpoint")

    def current_bar(self) -> int:
        return self.ctx.clock.bar

    def position(self) -> dict[str, Any] | None:
        # read fresh: the position at wake time, not the context the run started with
        pos = self.api.get_run_context(self.ctx.tenant_id, self.ctx.run_id).position
        if pos is None:
            return None
        held = pos.get("held_qty")
        return {**pos, "quantity": int(held)} if held is not None else dict(pos)

    def request_exit(self, quantity: int, reason: str) -> dict[str, Any]:
        try:
            return self.api.request_run_exit(
                self.ctx.tenant_id, self.ctx.run_id, quantity, reason[:200]
            )
        except ApiError as e:
            # the desk's own refusals (live book, nothing to sell, too many shares) are something
            # the monitor can read and finish on; any other fault fails the job so it retries
            if e.status not in (403, 409, 422):
                raise
            raise PlanRefused(
                f"The desk refused the exit ({e.status} {e.code}): {e.message}"
            ) from e

    def record_lesson(self, text: str) -> dict[str, Any]:
        raise NotAvailable("lessons need the v2 episodic memory endpoint")
