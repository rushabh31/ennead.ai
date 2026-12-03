"""One model turn: text and tool calls. A scripted model for offline runs and an Anthropic adapter.

Messages use a neutral shape:
  {"role": "system" | "user", "content": str}
  {"role": "assistant", "content": str, "tool_calls": [{"id", "name", "args"}]}
  {"role": "tool", "tool_call_id": str, "name": str, "content": str}
"""

import json
import os
from collections.abc import Callable
from dataclasses import dataclass, field
from decimal import Decimal
from typing import Any, Protocol

import httpx

from research_worker.gateway.base import (
    NormalizedUsage,
    ProviderError,
    ProviderTimeout,
    Tariff,
    refusal_billed,
)
from research_worker.gateway.providers import parse_wait, provider_error_detail
from research_worker.gateway.usage import MILLION, cost

EGRESS_ENV = "DESK_ALLOW_MODEL_EGRESS"


@dataclass
class ToolCall:
    id: str
    name: str
    args: dict[str, Any]


@dataclass
class Turn:
    text: str = ""
    tool_calls: list[ToolCall] = field(default_factory=list)
    cost: Decimal = Decimal(0)
    # what the provider reported, for metering; None for scripted turns
    usage: dict[str, Any] | None = None
    request_id: str | None = None
    resolved_model: str | None = None


class TurnModel(Protocol):
    def next_turn(self, role: str, messages: list[dict], tools: list[dict], step: int) -> Turn:
        """`step` counts this agent's earlier turns in its current task (0 first).

        A model may also define `prepare(frame_id=..., remaining_budget=...)`; the team calls it
        before every turn so the model can meter and cap the call. ScriptedTurns has none."""
        ...


Script = Turn | Callable[[list[dict]], Turn]


class ScriptedTurns:
    """Deterministic replay: the n-th turn of a role's task is `script[role][n]`.

    A turn is a pure function of (role, step), so a resumed run gets the same answers.
    `calls` records every invocation, so tests can prove no turn is repeated after a resume.
    """

    provider_type = "fixture"

    def __init__(self, script: dict[str, list[Script]]):
        self.script = script
        self.calls: list[tuple[str, int]] = []

    def next_turn(self, role: str, messages: list[dict], tools: list[dict], step: int) -> Turn:
        self.calls.append((role, step))
        turns = self.script.get(role, [])
        if step >= len(turns):
            return Turn(text="(no scripted turn)")
        t = turns[step]
        return t(messages) if callable(t) else t


class EgressDisabled(RuntimeError):
    pass


class SpendRefused(ProviderError):
    """The call was refused before any money moved: it cannot fit its cap or the budget."""

    def __init__(self, message: str):
        super().__init__("spend_refused", message, billed=False)


class ProviderOverloaded(ProviderTimeout):
    """A 5xx: the provider failed this call but may serve the next one, so the team may retry."""

    retryable = True


class AnthropicTurns:
    """Anthropic Messages API with tool use.

    Fail closed: a tariff and a per-call cap are required, and a call whose worst-case cost
    (estimated input tokens at the dearest input rate, plus `max_tokens` at the output rate)
    exceeds the cap or the remaining budget is refused before it is sent. Live egress needs the
    gateway's two gates, `provider == "live"` AND DESK_ALLOW_MODEL_EGRESS=1; only an explicitly
    injected `client` (a test transport) skips them. Wrap it in MeteredTurns to reserve and record
    spend through the internal API.
    """

    provider_type = "anthropic"

    def __init__(
        self,
        model: str,
        api_key: str,
        *,
        tariff: Tariff,
        per_call_cap: Decimal,
        endpoint: str = "https://api.anthropic.com",
        max_tokens: int = 2048,
        client: httpx.Client | None = None,
        provider: str = "fixture",
        allow_egress: bool | None = None,
    ):
        if tariff is None:
            raise ValueError("a tariff is required: unpriced model spend cannot be capped")
        if per_call_cap is None or per_call_cap <= 0:
            raise ValueError("a positive per_call_cap is required")
        if client is None and (
            allow_egress is False or provider != "live" or os.environ.get(EGRESS_ENV) != "1"
        ):
            raise EgressDisabled(f"a live model needs provider=live and {EGRESS_ENV}=1")
        self.model, self.max_tokens, self.tariff = model, max_tokens, tariff
        self.per_call_cap = per_call_cap
        self.remaining_budget: Decimal | None = None
        self.endpoint = endpoint.rstrip("/")
        self.client = client or httpx.Client(timeout=60.0)
        self.headers = {"x-api-key": api_key, "anthropic-version": "2023-06-01"}

    def prepare(self, frame_id: str = "", remaining_budget: Decimal | None = None) -> None:
        self.remaining_budget = remaining_budget

    def payload(self, messages: list[dict], tools: list[dict]) -> dict[str, Any]:
        system, body = to_anthropic(messages)
        return {
            "model": self.model,
            "max_tokens": self.max_tokens,
            "system": system,
            "messages": body,
            "tools": [
                {"name": t["name"], "description": t["description"], "input_schema": t["schema"]}
                for t in tools
            ],
        }

    def worst_case(self, payload: dict[str, Any]) -> Decimal:
        """Upper bound on one call. Characters / 3 over-counts tokens for English and JSON."""
        tokens = -(-len(json.dumps(payload)) // 3)
        t = self.tariff
        rate = max(
            t.uncached_input_per_million, t.cached_input_per_million, t.cache_write_per_million
        )
        return (tokens * rate + self.max_tokens * t.output_per_million) / MILLION

    def cap(self) -> Decimal:
        if self.remaining_budget is None:
            return self.per_call_cap
        return min(self.per_call_cap, self.remaining_budget)

    def next_turn(self, role: str, messages: list[dict], tools: list[dict], step: int) -> Turn:
        payload = self.payload(messages, tools)
        worst, cap = self.worst_case(payload), self.cap()
        if worst > cap:
            raise SpendRefused(f"worst-case cost ${worst} exceeds the ${cap} left for this call")
        try:
            r = self.client.post(f"{self.endpoint}/v1/messages", json=payload, headers=self.headers)
        except httpx.ConnectError as e:
            raise ProviderError("unreachable", str(e), billed=False) from e  # never reached it
        except httpx.TransportError as e:
            raise ProviderTimeout(f"transport failure: {e}") from e  # may have been billed
        detail, _ = provider_error_detail(r, auth=r.status_code in (401, 403))
        if r.status_code == 429:  # turned away before it ran; the provider says when to come back
            wait = parse_wait(r.headers.get("retry-after"))
            raise ProviderError("http_429", detail, retryable=True, retry_after=wait, billed=False)
        if 400 <= r.status_code < 500:
            # A 400 can come after generation, so its billing is unknown; 401/403/404/413/429
            # turn the request away before it runs (`refusal_billed`, as the gateway does).
            # Anthropic has no reply-validation 400 (Groq's `reply_invalid`): it does not check
            # tool input against the schema, our own validator does.
            raise ProviderError(
                f"http_{r.status_code}", detail, billed=refusal_billed(r.status_code)
            )
        if r.status_code >= 500:
            # 529 overloaded turns the request away before it runs; another 5xx may come after
            raise ProviderOverloaded(detail, billed=False if r.status_code == 529 else None)
        try:
            data = r.json()
            return from_anthropic(data, self.tariff)
        except (ValueError, KeyError, TypeError) as e:
            raise ProviderTimeout("unreadable provider response") from e


def to_anthropic(messages: list[dict]) -> tuple[str, list[dict]]:
    system = "\n\n".join(m["content"] for m in messages if m["role"] == "system")
    out: list[dict] = []
    for m in messages:
        if m["role"] == "system":
            continue
        if m["role"] == "user":
            out.append({"role": "user", "content": m["content"]})
        elif m["role"] == "assistant":
            blocks: list[dict] = (
                [{"type": "text", "text": m["content"]}]
                if str(m.get("content") or "").strip()
                else []
            )
            blocks += [
                {"type": "tool_use", "id": c["id"], "name": c["name"], "input": c["args"]}
                for c in m.get("tool_calls", [])
            ]
            if not blocks:  # the API rejects an empty assistant message
                blocks = [{"type": "text", "text": "(no reply)"}]
            out.append({"role": "assistant", "content": blocks})
        elif m["role"] == "tool":
            block = {
                "type": "tool_result",
                "tool_use_id": m["tool_call_id"],
                "content": m["content"],
            }
            # consecutive tool results share one user message, as the API requires
            if out and out[-1]["role"] == "user" and isinstance(out[-1]["content"], list):
                out[-1]["content"].append(block)
            else:
                out.append({"role": "user", "content": [block]})
    return system, out


def anthropic_usage(usage: dict) -> NormalizedUsage:
    return NormalizedUsage(
        uncached_input=int(usage.get("input_tokens", 0)),
        cached_input=int(usage.get("cache_read_input_tokens") or 0),
        cache_write=int(usage.get("cache_creation_input_tokens") or 0),
        output=int(usage.get("output_tokens", 0)),
        reasoning=0,
        reasoning_billing="subset",
    )


def from_anthropic(data: dict, tariff: Tariff | None) -> Turn:
    blocks = data.get("content", [])
    text = "".join(b.get("text", "") for b in blocks if b["type"] == "text")
    calls = [
        ToolCall(id=b["id"], name=b["name"], args=dict(b.get("input") or {}))
        for b in blocks
        if b["type"] == "tool_use"
    ]
    usage = data.get("usage") or {}
    spent = cost(anthropic_usage(usage), tariff) if tariff is not None else Decimal(0)
    return Turn(
        text=text,
        tool_calls=calls,
        cost=spent,
        usage=usage or None,
        request_id=data.get("id"),
        resolved_model=data.get("model"),
    )
