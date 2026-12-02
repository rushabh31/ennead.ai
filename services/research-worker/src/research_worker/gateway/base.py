"""Owner: task E. Provider adapter protocol and the types that cross it."""

from dataclasses import dataclass, field
from decimal import Decimal
from typing import Literal, Protocol
from uuid import UUID

from research_worker.models import ModelProfile, Reasoning


@dataclass
class ModelCapabilities:
    provider_type: str
    model: str
    # reasoning kinds the route accepts, besides "none"
    reasoning_kinds: tuple[str, ...] = ()
    structured_output: bool = True


@dataclass
class ModelRequest:
    """The caller fills messages and context identifiers; the gateway fills the route fields."""

    model: str
    messages: list[dict] = field(default_factory=list)
    role: str = ""
    fixture: str = ""
    max_output_tokens: int = 1024
    timeout_s: float = 15.0
    reasoning: Reasoning | None = None
    response_schema: dict | None = None
    # ids returned by Rust tools ("score", "scenario", "size_preview")
    tool_results: dict[str, str] = field(default_factory=dict)
    # worst-case input size, used for the budget upper bound
    input_tokens_bound: int | None = None
    included_ids: list[str] = field(default_factory=list)
    excluded_ids: list[str] = field(default_factory=list)
    prompt_digest: str = ""
    context_digest: str = ""
    # wall-clock epoch seconds after which no call may start
    deadline: float | None = None
    lease_epoch: int = 1
    # 1 for the first try of this invocation in this process
    sequence: int = 1


@dataclass
class Tariff:
    price_table_version: str
    uncached_input_per_million: Decimal
    cached_input_per_million: Decimal
    cache_write_per_million: Decimal
    output_per_million: Decimal
    reasoning_per_million: Decimal | None = None


@dataclass
class NormalizedUsage:
    uncached_input: int
    cached_input: int
    cache_write: int
    output: int
    reasoning: int
    reasoning_billing: Literal["subset", "separate", "none"]


@dataclass
class ModelResult:
    text: str
    parsed: dict | None
    provider_request_id: str | None
    resolved_model: str
    raw_usage: dict
    latency_ms: int
    finality: Literal["final", "pending"]
    reported_cost: Decimal | None = None


class ProviderAdapter(Protocol):
    provider_type: str

    def discover_models(self) -> list[str]: ...

    def capabilities(self, model: str) -> ModelCapabilities: ...

    def validate(self, profile: ModelProfile) -> list[str]:
        """Empty list = valid."""
        ...

    def estimate_upper_bound(self, request: ModelRequest, tariff: Tariff) -> Decimal: ...

    def invoke(self, request: ModelRequest, attempt_id: UUID) -> ModelResult:
        """Raises ProviderTimeout / ProviderError(kind)."""
        ...

    def cancel_attempt(self, attempt_id: UUID) -> None: ...

    def normalize_usage(self, raw: dict) -> NormalizedUsage: ...


class ProviderTimeout(Exception):
    """The request may have been billed unless `billed` says otherwise."""

    def __init__(self, message: str = "provider timeout", billed: bool | None = None):
        super().__init__(message)
        self.billed = billed


# HTTP statuses that turn a request away before the provider runs it: certainly not billed.
UNBILLED_STATUSES = frozenset({401, 403, 404, 413, 429})


def refusal_billed(status: int) -> bool | None:
    """Whether a request the provider answered with HTTP `status` was billed: False when it
    certainly was not (`UNBILLED_STATUSES`), None (unknown) for everything else. A 400 can come
    after generation (Groq `tool_use_failed` / `json_validate_failed`) and a 5xx after the model
    ran, so neither is ever booked as zero."""
    return False if status in UNBILLED_STATUSES else None


class ProviderError(Exception):
    """The provider refused the request, was unreachable or was never sent. `billed` is False
    only where the raise site says the provider certainly did not run the request (never sent, a
    local refusal, a connect failure, 401/403/404/413/429) and None when that is unknown (HTTP
    400, 5xx: the provider may have generated and charged before it failed). Unknown is the
    default, so a raise site that forgets the argument is never booked as zero: the gateway
    settles such an attempt `pending` and the reconciler looks the cost up or caps it."""

    def __init__(
        self,
        kind: str,
        message: str = "",
        *,
        retryable: bool = False,
        retry_after: float | None = None,
        billed: bool | None = None,
    ):
        super().__init__(message or kind)
        self.kind = kind
        self.billed = billed
        # 429, 5xx and 413 may succeed on another try; `retry_after` is the provider's own hint
        self.retryable = retryable
        self.retry_after = retry_after


class ProviderReplyInvalid(Exception):
    """The provider itself refused the reply as not matching the schema (Groq HTTP 400
    `json_validate_failed`, `tool_use_failed`). `text` is what the model wrote, when the provider
    says. Whether the rejected request was billed is unknown, so a run's gateway settles the
    attempt `pending` (never `failed_unbilled`: unknown billing is never booked as zero) and the
    reconciler caps it at the reservation's max_cost with cost basis `upper_bound`."""

    def __init__(self, message: str, text: str = ""):
        super().__init__(message)
        self.text = text


class Abstain(Exception):
    """The run cannot continue to a proposal; `reason_code` is the internal.v1 abstain code."""

    def __init__(self, reason_code: str, message: str):
        super().__init__(f"{reason_code}: {message}")
        self.reason_code = reason_code
        self.message = message


def estimate_tokens(text: str) -> int:
    return -(-len(text) // 4)
