"""The Trade Plan and the envelope it must fit inside.

Agents author plans. The envelope is built only from tool results (the Rust ranking and sizing),
never from model text, so a model cannot widen its own limits. Rust re-checks at admission; these
checks reject a bad plan early and tell the agent why, so it can fix it.
"""

import hashlib
import json
from decimal import Decimal
from typing import Any

from pydantic import BaseModel, ConfigDict, Field, field_validator, model_validator

from research_worker.models import ExitPolicy, Ranking, SizingResult

MAX_BAR = 23
PRICE_PLACES = (
    2  # the contract's money precision (half-even); more places are rejected, not rounded
)


def _two_places(v: Decimal | None) -> Decimal | None:
    if v is not None and (not v.is_finite() or v != v.quantize(Decimal(1).scaleb(-PRICE_PLACES))):
        raise ValueError(f"price {v} must have at most {PRICE_PLACES} decimal places")
    return v


PRICE = r"^\d+(\.\d{1,2})?$"


class Target(BaseModel):
    model_config = ConfigDict(extra="forbid")
    price: Decimal
    quantity: int = Field(ge=1)

    @field_validator("price")
    @classmethod
    def _price_places(cls, v: Decimal) -> Decimal:
        return _two_places(v)  # type: ignore[return-value]


class TradePlan(BaseModel):
    """A versioned plan: where to enter, where it is planned to exit, and what ends the thesis."""

    model_config = ConfigDict(extra="forbid")
    version: int = Field(default=1, ge=1)
    instrument_id: str
    strategy_version: str
    thesis: str = Field(min_length=1, max_length=400)
    entry_limit: Decimal
    quantity: int = Field(ge=1)
    stop: Decimal
    # The proposal contract has one scale-out (the first target) and an optional final target
    # (the second), which sells exactly the shares left after the scale-out.
    targets: list[Target] = Field(min_length=1, max_length=2)
    trailing_exit: Decimal | None = None
    time_stop_bar: int = Field(ge=0, le=MAX_BAR)
    invalidation: list[str] = Field(min_length=1, max_length=5)
    evidence_refs: list[str] = Field(min_length=1)
    reason: str = Field(min_length=1, max_length=300)

    @field_validator("entry_limit", "stop", "trailing_exit")
    @classmethod
    def _price_places(cls, v: Decimal | None) -> Decimal | None:
        return _two_places(v)

    @model_validator(mode="after")
    def _final_target(self) -> "TradePlan":
        if len(self.targets) == 2:
            first, second = self.targets
            if second.price <= first.price:
                raise ValueError(
                    f"the second target {second.price} must be above the first {first.price}"
                )
            if second.quantity != self.quantity - first.quantity:
                raise ValueError(
                    f"the second target sells the remainder after the scale-out: "
                    f"{self.quantity - first.quantity} shares, not {second.quantity}"
                )
        return self

    def key(self) -> str:
        return pair_key(self.instrument_id, self.strategy_version)

    def digest(self) -> str:
        body = self.model_dump(mode="json", exclude={"version", "reason"})
        raw = json.dumps(body, sort_keys=True, separators=(",", ":"))
        return "sha256:" + hashlib.sha256(raw.encode()).hexdigest()

    def exit_policy(self, review_after_entry_bars: int = 2) -> ExitPolicy:
        """The plan in the proposal contract's terms: the first target is the scale-out, the
        second (when present) the final target."""
        first = self.targets[0]
        extra: dict[str, Any] = {}
        if len(self.targets) == 2:
            extra["final_target"] = {"trigger_close_gte": str(self.targets[1].price)}
        return ExitPolicy.model_validate(
            {
                "protective_stop": {
                    "trigger": str(self.stop),
                    "order_type": "stop",
                    "native_required": True,
                },
                "scale_out": {"trigger_close_gte": str(first.price), "quantity": first.quantity},
                "trailing_exit": {
                    "after_scale_out": True,
                    "trigger_close_lte": str(self.trailing_exit or self.stop),
                },
                "review_after_entry_bars": review_after_entry_bars,
                "time_stop_bar": self.time_stop_bar,
                **extra,
            }
        )


# JSON schema handed to models. Prices are strings so no float ever carries money.
PLAN_SCHEMA: dict[str, Any] = {
    "type": "object",
    "additionalProperties": False,
    "required": [
        "instrument_id",
        "strategy_version",
        "thesis",
        "entry_limit",
        "quantity",
        "stop",
        "targets",
        "time_stop_bar",
        "invalidation",
        "evidence_refs",
        "reason",
    ],
    "properties": {
        "instrument_id": {"type": "string"},
        "strategy_version": {"type": "string"},
        "thesis": {"type": "string", "maxLength": 400},
        "entry_limit": {"type": "string", "pattern": PRICE},
        "quantity": {"type": "integer", "minimum": 1},
        "stop": {"type": "string", "pattern": PRICE},
        "targets": {
            "type": "array",
            "minItems": 1,
            "maxItems": 2,
            "description": "First: the scale-out. Optional second: the final target, above the "
            "first, selling exactly the shares left after the scale-out.",
            "items": {
                "type": "object",
                "additionalProperties": False,
                "required": ["price", "quantity"],
                "properties": {
                    "price": {"type": "string", "pattern": PRICE},
                    "quantity": {"type": "integer", "minimum": 1},
                },
            },
        },
        "trailing_exit": {"type": "string", "pattern": PRICE},
        "time_stop_bar": {"type": "integer", "minimum": 0, "maximum": MAX_BAR},
        "invalidation": {
            "type": "array",
            "minItems": 1,
            "maxItems": 5,
            "items": {"type": "string"},
        },
        "evidence_refs": {"type": "array", "minItems": 1, "items": {"type": "string"}},
        "reason": {"type": "string", "maxLength": 300},
    },
}


def pair_key(instrument_id: str, strategy_version: str) -> str:
    return f"{instrument_id}|{strategy_version}"


class Envelope(BaseModel):
    """What the tools have established so far. Stored in graph state as JSON, so a resumed run
    (often a new process) rebuilds everything from the checkpoint and nothing from memory.

    FROZEN INTERFACE (shared by plan.py, tools.py, backend.py):
    - `ranking` is the Rust ranking exactly as returned (`Ranking.model_dump(mode="json")`).
    - `eligible`: pair key -> score_bp for pairs Rust marked Eligible (never re-ranked here).
    - `top`: Rust's `ranking.selected` pair key, or None when Rust selected nothing.
    - `sized`: pair key -> the full `SizingResult.model_dump(mode="json")` for that pair.
    - `evidence`: ref -> {"instrument_id", "category", "syndicated_of"} for every ref read.
    - `current_bar`: the run-clock bar the plan is judged at.
    """

    model_config = ConfigDict(extra="forbid")
    ranking_id: str | None = None
    ranking: dict[str, Any] | None = None
    eligible: dict[str, Decimal] = {}
    top: str | None = None
    sized: dict[str, dict[str, Any]] = {}
    evidence: dict[str, dict[str, Any]] = {}
    current_bar: int = 0

    @property
    def evidence_refs(self) -> list[str]:
        return sorted(self.evidence)

    def set_clock(self, bar: int) -> None:
        self.current_bar = bar

    def record_ranking(self, ranking: Ranking) -> None:
        # sizes belong to the ranking they were made for
        self.sized = {}
        self.ranking_id = ranking.ranking_id
        self.ranking = ranking.model_dump(mode="json")
        self.eligible = {
            pair_key(p.instrument_id, p.strategy_version): Decimal(p.score_bp)
            for p in ranking.pairs
            if p.state.lower() == "eligible" and p.score_bp is not None
        }
        s = ranking.selected
        self.top = (
            pair_key(s.instrument_id, s.strategy_version)
            if s is not None and s.instrument_id and s.strategy_version
            else None
        )

    def record_sizing(self, instrument_id: str, strategy_version: str, s: SizingResult) -> None:
        self.sized[pair_key(instrument_id, strategy_version)] = s.model_dump(mode="json")

    def record_evidence(self, items: list[dict[str, Any]]) -> None:
        for i in items:
            self.evidence[i["ref"]] = {
                "instrument_id": i.get("instrument_id"),
                "category": i.get("category"),
                "syndicated_of": i.get("syndicated_of"),
            }

    def check_entry(self, plan: TradePlan) -> list[str]:
        """Every reason the plan is outside the envelope. Empty means it fits.

        The bounds below are a guard: `propose_plan` fills quantity, prices and exits from the
        sizing and the exit policy, and the backend submits only those exact terms."""
        not_ready = self.not_ready(plan.instrument_id, plan.strategy_version)
        if not_ready:
            return [not_ready]
        sized = self.sized[plan.key()]
        out = []
        # bounds only: propose_plan fills Rust's exact sized terms, and the backend submits
        # nothing else (`_check_terms`), so these never fire for a proposed plan
        limit, floor = Decimal(sized["limit_price"]), Decimal(sized["stop_trigger"])
        if plan.quantity > sized["quantity"]:
            out.append(f"Quantity {plan.quantity} exceeds the sized maximum {sized['quantity']}.")
        if plan.entry_limit > limit:
            out.append(f"Entry limit {plan.entry_limit} is above the sized limit {limit}.")
        if plan.stop < floor:
            out.append(f"Stop {plan.stop} is looser than the strategy floor {floor}.")
        # the terms below are the desk's and the strategy's: the agent cannot repair them
        desk = " These are the desk's terms: size again later or abstain."
        if plan.stop >= plan.entry_limit:
            out.append("The stop must be below the entry limit." + desk)
        if any(t.price <= plan.entry_limit for t in plan.targets):
            out.append("Every target must be above the entry limit." + desk)
        if sum(t.quantity for t in plan.targets) > plan.quantity:
            out.append("Target quantities add up to more than the position." + desk)
        if plan.trailing_exit is not None and plan.trailing_exit <= plan.stop:
            out.append("The trailing exit must be above the stop." + desk)
        if plan.time_stop_bar <= self.current_bar:
            out.append("The time limit is already in the past." + desk)
        unknown = [r for r in plan.evidence_refs if r not in self.evidence]
        if unknown:
            out.append(f"Cited evidence was never read: {', '.join(unknown)}.")
        # The desk checks the proposal's refs against the run's pinned snapshot and refuses it
        # (422, the run ends TERMS_INVALID) unless EVERY cited ref is a confirmed issuer release
        # about the instrument. The same rule here, by ref, so that the model can correct it.
        read = [r for r in plan.evidence_refs if r in self.evidence]
        other = [r for r in read if not self._is_issuer_release(r, plan.instrument_id)]
        if other:
            out.append(
                f"Cite only issuer releases about {plan.instrument_id}: drop "
                f"{', '.join(other)} (a syndicated copy, commentary or another instrument)."
            )
        elif not read:
            out.append(
                f"Cite at least one issuer release about {plan.instrument_id} "
                "(not a syndicated copy or commentary)."
            )
        return out

    def not_ready(self, instrument_id: str, strategy_version: str) -> str | None:
        """Why this pair cannot be proposed yet (unscored, ineligible, unsized), or None."""
        if self.ranking_id is None:
            return "Score the candidates with screen_and_score before proposing."
        if pair_key(instrument_id, strategy_version) not in self.eligible:
            return f"{strategy_version} on {instrument_id} is not an eligible pair."
        if pair_key(instrument_id, strategy_version) not in self.sized:
            return "Size this pair with size_preview before proposing."
        return None

    def _is_issuer_release(self, ref: str, instrument_id: str) -> bool:
        e = self.evidence.get(ref)
        return (
            e is not None
            and e.get("category") == "issuer_release"
            and e.get("syndicated_of") is None
            and e.get("instrument_id") == instrument_id
        )

    def off_top(self, plan: TradePlan) -> bool:
        return self.top is not None and plan.key() != self.top


def check_revision(
    old: TradePlan, new: TradePlan, held: int, current_bar: int | None = None
) -> list[str]:
    """In a trade a revision may only reduce risk: never add size, never loosen the stop or the
    trailing exit, never extend the time limit, never switch instrument or strategy, never add or
    remove the final target (it may move up or down). Fails closed when no position is known.
    Versions are set by the caller."""
    out = []
    if isinstance(held, bool) or not isinstance(held, int):
        return ["The held quantity is unreadable, so the plan cannot be revised."]
    if held < 1:
        out.append("No open position is known for this plan, so it cannot be revised.")
    if new.key() != old.key():
        out.append("A revision cannot change the instrument or strategy.")
    if new.quantity > old.quantity:
        out.append("A revision cannot add size.")
    if new.stop < old.stop:
        out.append(f"A revision cannot lower the stop below {old.stop}.")
    old_trail = old.trailing_exit if old.trailing_exit is not None else old.stop
    if new.trailing_exit is None:
        if old.trailing_exit is not None:
            out.append(f"A revision cannot drop the trailing exit at {old.trailing_exit}.")
    else:
        if new.trailing_exit < old_trail:
            out.append(f"A revision cannot lower the trailing exit below {old_trail}.")
        if new.trailing_exit <= new.stop:
            out.append("The trailing exit must be above the stop.")
    if new.time_stop_bar > old.time_stop_bar:
        out.append("A revision cannot extend the time limit.")
    if current_bar is not None and new.time_stop_bar <= current_bar:
        out.append(f"The time limit must be after the current bar {current_bar}.")
    if len(new.targets) > len(old.targets):
        out.append("A revision cannot add a final target.")
    elif len(new.targets) < len(old.targets):
        out.append(f"A revision cannot remove the final target at {old.targets[1].price}.")
    if sum(t.quantity for t in new.targets) > new.quantity:
        out.append(f"Target quantities exceed the plan's {new.quantity} shares.")
    # A final target sells only what remains, so the shares held bound the scale-out alone.
    if held >= 1 and new.targets[0].quantity > held:
        out.append(f"Target quantities exceed the {held} shares held.")
    return out
