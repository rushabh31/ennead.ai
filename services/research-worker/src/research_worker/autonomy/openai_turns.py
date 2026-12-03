"""One model turn over an OpenAI-compatible chat-completions API (openai, groq, openrouter,
ollama's /v1, a custom local server), with the same fail-closed spend and egress gates as
`AnthropicTurns`.

Endpoint and header convention (as `gateway/providers.py`): POST `{endpoint}/chat/completions`
with `Authorization: Bearer <key>` (no header for a keyless local server). `endpoint` is the
provider's base including its version prefix (`https://api.groq.com/openai/v1`).

`Turn.usage` carries the provider's raw usage plus the same counts under the Anthropic-shaped keys
(`input_tokens`, `cache_read_input_tokens`, `output_tokens`), because `MeteredTurns` normalises
usage with those keys. Cost is computed here from the raw counts with the tariff, as Decimal.
"""

import json
import os
from dataclasses import replace
from decimal import Decimal
from typing import Any

import httpx

from research_worker.autonomy.turns import (
    EGRESS_ENV,
    EgressDisabled,
    ProviderOverloaded,
    SpendRefused,
    ToolCall,
    Turn,
)
from research_worker.gateway.base import (
    NormalizedUsage,
    ProviderError,
    ProviderTimeout,
    Tariff,
    refusal_billed,
)
from research_worker.gateway.providers import _clean, parse_wait, provider_error_detail, without
from research_worker.gateway.usage import MILLION, cost

# providers whose chat endpoint wants max_completion_tokens (as the gateway's Groq adapter)
COMPLETION_TOKENS = frozenset({"openai", "groq"})


class OpenAITurns:
    provider_type: str

    def __init__(
        self,
        model: str,
        api_key: str,
        *,
        tariff: Tariff,
        per_call_cap: Decimal,
        endpoint: str,
        max_tokens: int = 2048,
        client: httpx.Client | None = None,
        provider: str = "fixture",
        allow_egress: bool | None = None,
        provider_type: str = "openai",
    ):
        if tariff is None:
            raise ValueError("a tariff is required: unpriced model spend cannot be capped")
        if per_call_cap is None or per_call_cap <= 0:
            raise ValueError("a positive per_call_cap is required")
        if not endpoint:
            raise ValueError("an endpoint is required")
        if client is None and (
            allow_egress is False or provider != "live" or os.environ.get(EGRESS_ENV) != "1"
        ):
            raise EgressDisabled(f"a live model needs provider=live and {EGRESS_ENV}=1")
        self.provider_type = provider_type
        self.model, self.max_tokens, self.tariff = model, max_tokens, tariff
        self.per_call_cap = per_call_cap
        self.remaining_budget: Decimal | None = None
        self.endpoint = endpoint.rstrip("/")
        self.client = client or httpx.Client(timeout=60.0)
        self.headers = {"Authorization": f"Bearer {api_key}"} if api_key else {}

    def prepare(self, frame_id: str = "", remaining_budget: Decimal | None = None) -> None:
        self.remaining_budget = remaining_budget

    def payload(self, messages: list[dict], tools: list[dict]) -> dict[str, Any]:
        limit = "max_completion_tokens" if self.provider_type in COMPLETION_TOKENS else "max_tokens"
        body: dict[str, Any] = {
            "model": self.model,
            limit: self.max_tokens,
            "messages": to_openai(messages),
        }
        if tools:
            body["tools"] = [
                {
                    "type": "function",
                    "function": {
                        "name": t["name"],
                        "description": t["description"],
                        "parameters": loose(t["schema"]),
                    },
                }
                for t in tools
            ]
            body["tool_choice"] = "auto"
        if self.provider_type == "openrouter":
            body["provider"] = {"allow_fallbacks": False}  # never switch venue silently
            body["usage"] = {"include": True}
        return body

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
            r = self.client.post(
                f"{self.endpoint}/chat/completions", json=payload, headers=self.headers
            )
        except httpx.ConnectError as e:
            raise ProviderError("unreachable", str(e), billed=False) from e  # never reached it
        except httpx.TransportError as e:
            raise ProviderTimeout(f"transport failure: {e}") from e  # may have been billed
        detail, err = provider_error_detail(r, auth=r.status_code in (401, 403))
        if r.status_code == 400 and err.get("code") in ("json_validate_failed", "tool_use_failed"):
            # the model's own malformed reply: the team shows it to the agent for one repair turn
            wrote = _clean(err.get("failed_generation") or "")  # one line, at most 300 chars
            raise ProviderError("reply_invalid", f"{detail}. You wrote: {wrote}", billed=None)
        if r.status_code == 429:  # turned away before it ran; the provider says when to come back
            h = r.headers
            wait = parse_wait(
                h.get("retry-after")
                or h.get("x-ratelimit-reset-tokens")
                or h.get("x-ratelimit-reset-requests")
            )
            raise ProviderError("http_429", detail, retryable=True, retry_after=wait, billed=False)
        if 400 <= r.status_code < 500:
            # A 400 can come AFTER generation (Groq `tool_use_failed` / `json_validate_failed`), so
            # its billing is unknown; 401/403/404/413/429 turn the request away before it runs
            # (`refusal_billed`, the same rule as the gateway's HTTP adapters).
            raise ProviderError(
                f"http_{r.status_code}",
                detail,  # the provider's code and message, never the request or a key
                billed=refusal_billed(r.status_code),
            )
        if r.status_code >= 500:
            # no OpenAI-compatible 5xx says the request never ran (unlike Anthropic's 529)
            raise ProviderOverloaded(detail, billed=None)
        try:
            data = json.loads(r.content, parse_float=Decimal)
            turn = from_openai(data, self.tariff, prefix=f"{role}-{step}")
        except (ValueError, KeyError, TypeError, IndexError, AttributeError) as e:
            raise ProviderTimeout("unreadable provider response") from e
        if "input_tokens" not in (turn.usage or {}):
            # billing is unknown: count the worst case against the local budget, never zero
            turn = replace(turn, cost=min(worst, cap))
        return turn


def loose(schema: Any) -> Any:
    """The schema without length limits, for the provider. Our validator keeps them; a provider
    that enforces them (Groq) rejects the reply after generating it, which wastes the turn."""
    return without(schema, ("maxLength", "minLength"))


def to_openai(messages: list[dict]) -> list[dict]:
    out: list[dict] = []
    for m in messages:
        role = m["role"]
        if role in ("system", "user"):
            out.append({"role": role, "content": m["content"]})
        elif role == "assistant":
            text = str(m.get("content") or "")
            calls = [
                {
                    "id": c["id"],
                    "type": "function",
                    "function": {
                        "name": c["name"],
                        "arguments": json.dumps(c["args"], sort_keys=True, default=str),
                    },
                }
                for c in m.get("tool_calls", [])
            ]
            msg: dict[str, Any] = {"role": "assistant", "content": text if text.strip() else None}
            if calls:
                msg["tool_calls"] = calls
            elif msg["content"] is None:
                msg["content"] = "(no reply)"  # a bare empty assistant message is rejected
            out.append(msg)
        elif role == "tool":
            out.append({"role": "tool", "tool_call_id": m["tool_call_id"], "content": m["content"]})
    return out


def _count(value: Any) -> int:
    """A token count: a whole number of at least zero. Anything else is unknown billing."""
    if value is None or isinstance(value, bool):
        raise ValueError("missing token count")
    n = int(value)
    if n < 0:
        raise ValueError("negative token count")
    return n


def openai_usage(usage: dict) -> NormalizedUsage:
    """Raises ValueError when the prompt or completion count is missing or negative: the usage is
    then unknown, and unknown billing is never read as zero. Cached and reasoning counts are
    clamped to the counts they are part of."""
    prompt = _count(usage.get("prompt_tokens"))
    completion = _count(usage.get("completion_tokens"))
    details = usage.get("prompt_tokens_details") or {}
    cached = min(_count(details.get("cached_tokens") or 0), prompt)
    reasoning = min(
        _count((usage.get("completion_tokens_details") or {}).get("reasoning_tokens") or 0),
        completion,
    )
    return NormalizedUsage(
        uncached_input=prompt - cached,
        cached_input=cached,
        cache_write=0,
        output=completion,
        reasoning=reasoning,
        reasoning_billing="subset" if reasoning else "none",
    )


def from_openai(data: dict, tariff: Tariff | None, prefix: str = "call") -> Turn:
    message = data["choices"][0]["message"]
    text = message.get("content") or ""
    calls: list[ToolCall] = []
    broken: list[str] = []
    for n, c in enumerate(message.get("tool_calls") or []):
        fn = c["function"]
        name = str(fn["name"])
        raw = fn.get("arguments")
        try:
            args = {} if raw is None or not str(raw).strip() else json.loads(raw)
        except (ValueError, TypeError):
            args = None
        if not isinstance(args, dict):
            broken.append(name)
            continue
        calls.append(ToolCall(id=str(c.get("id") or f"{prefix}-{n}"), name=name, args=args))
    if broken:
        note = (
            f"The model sent malformed arguments for {', '.join(broken)}; "
            "no call was made. Send the arguments as one valid JSON object."
        )
        text = f"{text}\n{note}".strip()
    usage = data.get("usage") or {}
    spent = Decimal(0)
    shaped: dict[str, Any] | None = dict(usage) if usage else None
    if usage:
        try:
            n_usage = openai_usage(usage)
            known = cost(n_usage, tariff) if tariff is not None else Decimal(0)
            if known < 0:
                raise ValueError("negative cost")
        except (ValueError, TypeError, ArithmeticError):
            pass  # unknown billing: no shaped counts, so the meter settles it pending
        else:
            spent = known
            shaped = {
                **usage,
                "input_tokens": n_usage.uncached_input,
                "cache_read_input_tokens": n_usage.cached_input,
                "output_tokens": n_usage.output,
            }
    return Turn(
        text=text,
        tool_calls=calls,
        cost=spent,
        usage=shaped,
        request_id=data.get("id"),
        resolved_model=data.get("model"),
    )
