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


class ProviderError(Exception):
    """The provider did not bill the request (refused, unreachable or never sent)."""

    def __init__(self, kind: str, message: str = ""):
        super().__init__(message or kind)
        self.kind = kind


class Abstain(Exception):
    """The run cannot continue to a proposal; `reason_code` is the internal.v1 abstain code."""

    def __init__(self, reason_code: str, message: str):
        super().__init__(f"{reason_code}: {message}")
        self.reason_code = reason_code
        self.message = message


def estimate_tokens(text: str) -> int:
    return -(-len(text) // 4)
