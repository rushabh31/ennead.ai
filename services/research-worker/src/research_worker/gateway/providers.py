"""Owner: task E. The six real provider adapters plus custom (OpenAI-compatible).

Request and response shapes follow the providers' public API documentation; they are tested
against hand-authored recordings only. A network call happens only when the worker runs with
`--provider profile` (alias `live`) AND `DESK_ALLOW_MODEL_EGRESS=1`. A key is sent only to the
provider type's default host or to a local host, and in clear text only to a local host.
"""

import json
import os
import re
import time
from decimal import Decimal
from pathlib import Path
from typing import Any, ClassVar
from uuid import UUID

import httpx

from research_worker.config import Settings
from research_worker.gateway.base import (
    ModelCapabilities,
    ModelRequest,
    ModelResult,
    NormalizedUsage,
    ProviderError,
    ProviderReplyInvalid,
    ProviderTimeout,
    Tariff,
    estimate_tokens,
    refusal_billed,
)
from research_worker.gateway.usage import MILLION
from research_worker.models import ModelProfile, ProviderCredential

# loopback and the compose `ollama` service: the only hosts that may be reached without TLS
LOCAL_HOSTS = frozenset({"localhost", "127.0.0.1", "::1", "ollama"})
EGRESS_ENV = "DESK_ALLOW_MODEL_EGRESS"
EFFORTS = ("default", "low", "medium", "high")
TOGGLES = ("default", "enabled", "disabled")


def resolve_key(provider: str, secret_ref: str | None) -> str | None:
    """Secret references are opaque; the key is mounted per provider type, as
    `DESK_MODEL_KEY_<PROVIDER>` or `/run/secrets/model_<provider>`."""
    if secret_ref is None:
        return None
    value = os.environ.get(f"DESK_MODEL_KEY_{provider.upper()}")
    if value:
        return value
    path = Path(f"/run/secrets/model_{provider}")
    return path.read_text("utf-8").strip() if path.is_file() else None


def key_for(
    provider: str, credential: ProviderCredential | None, secret_ref: str | None
) -> str | None:
    """Session keys come from the desk API's memory, vault keys from the mounted secret."""
    if credential is None:
        return resolve_key(provider, secret_ref)
    if credential.method == "session":
        return credential.key
    if credential.method == "vault":
        return resolve_key(provider, secret_ref or "vault")
    return None


def parse_json(text: str, parse_float: type[Decimal] | None = None) -> dict | None:
    try:
        value = json.loads(text, parse_float=parse_float)
    except ValueError:
        return None
    return value if isinstance(value, dict) else None


MAX_ERROR_TEXT = 300
_DURATION = re.compile(r"(?:(\d+(?:\.\d+)?)(ms|h|m|s))")


def parse_wait(value: str | None) -> float | None:
    """Seconds from a Retry-After or x-ratelimit-reset value: `7`, `2.5s`, `1m30.5s`, `250ms`."""
    if not value:
        return None
    value = value.strip()
    try:
        return max(0.0, float(value))
    except ValueError:
        pass
    parts = _DURATION.findall(value)
    if not parts or "".join(n + u for n, u in parts) != value:
        return None
    scale = {"ms": 0.001, "s": 1.0, "m": 60.0, "h": 3600.0}
    return sum(float(n) * scale[u] for n, u in parts)


def _clean(text: object) -> str:
    return " ".join(str(text).split())[:MAX_ERROR_TEXT]


NAMED_SCHEMAS = frozenset({"properties", "patternProperties", "$defs", "definitions"})


def without(schema: Any, keys: tuple[str, ...]) -> Any:
    """The schema without `keys`, for a provider that rejects them. Our own validation of the
    reply (RoleOutput, the team's tool validator) still enforces them."""
    if isinstance(schema, dict):
        return {
            # a map of names to schemas: its keys are names (a property may be called `maximum`)
            k: {n: without(s, keys) for n, s in v.items()}
            if k in NAMED_SCHEMAS and isinstance(v, dict)
            else without(v, keys)
            for k, v in schema.items()
            if k not in keys
        }
    if isinstance(schema, list):
        return [without(v, keys) for v in schema]
    return schema


# Anthropic structured outputs refuse these (HTTP 400), as its SDKs document; they strip them too
ANTHROPIC_UNSUPPORTED = (
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
)


def provider_error_detail(response: httpx.Response, *, auth: bool = False) -> tuple[str, dict]:
    """`HTTP 400 invalid_request_error/response_format: <message>` from the provider's error
    body: only its code, type, param and a truncated message. Never the request or any header.
    For an auth failure (`auth`) only the code and type are kept: a rejected-credential message
    can echo part of the key."""
    detail = f"HTTP {response.status_code}"
    try:
        body = response.json()
    except ValueError:
        return detail, {}
    err = body.get("error") if isinstance(body, dict) else None
    if isinstance(err, str):
        err = {"message": err}
    if not isinstance(err, dict):
        return detail, {}
    keys = ("code", "type") if auth else ("code", "type", "param")
    tags = "/".join(_clean(err[k]) for k in keys if err.get(k))
    message = "" if auth else _clean(err.get("message", ""))
    if tags:
        detail += f" {tags}"
    if message:
        detail += f": {message}"
    return detail, err


class HttpAdapter:
    provider_type: str
    default_endpoint: ClassVar[str] = ""
    reasoning_kinds: ClassVar[tuple[str, ...]] = ("effort",)
    needs_key: ClassVar[bool] = True
    models_path: ClassVar[str] = "/models"
    # the top-level request field that carries the reasoning setting, when there is one
    reasoning_param: ClassVar[str | None] = None

    def __init__(
        self,
        profile: ModelProfile | None,
        api_key: str | None,
        egress_allowed: bool,
        endpoint: str | None = None,
    ):
        endpoint = endpoint or (profile.endpoint if profile else None)
        self.endpoint = (endpoint or self.default_endpoint).rstrip("/")
        self._key = api_key
        self._egress = egress_allowed

    @classmethod
    def from_settings(
        cls,
        profile: ModelProfile | None,
        settings: Settings,
        credential: ProviderCredential | None = None,
    ) -> "HttpAdapter":
        """Without a profile (a provider probe) the credential names the connection."""
        egress = settings.provider != "fixture" and os.environ.get(EGRESS_ENV) == "1"
        secret_ref = profile.secret_ref if profile else None
        key = key_for(cls.provider_type, credential, secret_ref)
        return cls(profile, key, egress, credential.endpoint if credential else None)

    def key_refusal(self, url: str) -> str | None:
        """Why the key must not be sent to `url`; None when there is no key or it may be."""
        if not self._key:
            return None
        if not all("!" <= c <= "~" for c in self._key):
            return "the credential is malformed"
        try:
            target = httpx.URL(url)
            default = httpx.URL(self.default_endpoint).host
        except httpx.InvalidURL:
            return "endpoint is not a valid URL"
        if target.host in LOCAL_HOSTS:
            return None
        if not default or target.host != default:
            return f"endpoint host may not receive the {self.provider_type} key"
        if target.scheme != "https":
            return "a key is sent over https only"
        return None

    # provider specifics
    def headers(self) -> dict[str, str]:
        return {"Authorization": f"Bearer {self._key}"} if self._key else {}

    def build(self, request: ModelRequest) -> tuple[str, dict[str, Any]]:
        raise NotImplementedError

    def parse(self, data: dict) -> tuple[str, str | None, str | None, dict]:
        """(text, request id, resolved model, raw usage)."""
        raise NotImplementedError

    def normalize_usage(self, raw: dict) -> NormalizedUsage:
        raise NotImplementedError

    def reported_cost(self, raw: dict) -> Decimal | None:
        return None

    def model_names(self, data: dict) -> list[str]:
        return [m["id"] for m in data["data"]]

    # protocol
    def capabilities(self, model: str) -> ModelCapabilities:
        return ModelCapabilities(self.provider_type, model, self.reasoning_kinds)

    def validate(self, profile: ModelProfile) -> list[str]:
        errors = []
        if profile.provider != self.provider_type:
            errors.append(f"profile provider is {profile.provider}, not {self.provider_type}")
        if not self.endpoint.startswith(("https://", "http://")):
            errors.append("endpoint must be an http(s) URL")
        elif refusal := self.key_refusal(self.endpoint):
            errors.append(refusal)
        kind, value = profile.reasoning.kind, profile.reasoning.value
        if kind != "none" and kind not in self.capabilities(profile.model_ref).reasoning_kinds:
            errors.append(f"reasoning.kind={kind} is not supported by {self.provider_type}")
        else:
            valid = {
                "effort": value in EFFORTS,
                "adaptive": value in EFFORTS,
                "toggle": value in TOGGLES,
                "tokens": value == "default" or (value.isdigit() and int(value) <= 32768),
                "none": value == "default",
            }[kind]
            if not valid:
                errors.append(f"reasoning.value={value!r} is not valid for kind {kind}")
        if profile.limits.max_output_tokens < 1:
            errors.append("limits.max_output_tokens must be positive")
        return errors

    def estimate_upper_bound(self, request: ModelRequest, tariff: Tariff) -> Decimal:
        tokens = request.input_tokens_bound
        if tokens is None:
            tokens = sum(estimate_tokens(m["content"]) for m in request.messages)
        input_rate = max(tariff.uncached_input_per_million, tariff.cache_write_per_million)
        output_rate = tariff.output_per_million
        if self.separate_reasoning:
            # thoughts are billed on top of the candidate tokens
            reasoning = tariff.reasoning_per_million
            output_rate += output_rate if reasoning is None else reasoning
        return (tokens * input_rate + request.max_output_tokens * output_rate) / MILLION

    separate_reasoning: ClassVar[bool] = False

    def cancel_attempt(self, attempt_id: UUID) -> None:
        """Calls are synchronous: the timeout is the only cancellation, and an abandoned call
        stays `pending` until reconciled."""

    def _send(
        self,
        method: str,
        url: str,
        timeout_s: float,
        parse_float: type[Decimal] | None = None,
        **kwargs: Any,
    ) -> dict:
        if not self._egress:
            raise ProviderError("egress_disabled", "model egress is not enabled", billed=False)
        if self.needs_key and not self._key:
            raise ProviderError("auth", f"no credential for {self.provider_type}", billed=False)
        if refusal := self.key_refusal(url):
            raise ProviderError("forbidden_endpoint", refusal, billed=False)
        try:
            # a clear-text local call must not be routed through an environment proxy
            response = httpx.request(
                method,
                url,
                headers=self.headers(),
                timeout=timeout_s,
                trust_env=not url.startswith("http://"),
                **kwargs,
            )
        except (httpx.ConnectError, httpx.ConnectTimeout) as e:
            raise ProviderError("outage", type(e).__name__, billed=False) from e  # never connected
        except httpx.TimeoutException as e:
            raise ProviderTimeout(type(e).__name__) from e
        except httpx.TransportError as e:
            # the request may have reached the provider
            raise ProviderTimeout(type(e).__name__) from e
        status = response.status_code
        if status >= 300:
            self._refuse(response)
        data = parse_json(response.text, parse_float)
        if data is None:
            raise ProviderTimeout("unreadable provider response")
        return data

    def _refuse(self, response: httpx.Response) -> None:
        status = response.status_code
        detail, err = provider_error_detail(response, auth=status in (401, 403))
        if status in (401, 403):
            raise ProviderError("auth", detail, billed=False)
        # A reply the provider itself refused (bad JSON, or a tool call when none was offered) is a
        # bad reply, not an outage: it feeds the one repair turn.
        if status == 400 and err.get("code") in ("json_validate_failed", "tool_use_failed"):
            raise ProviderReplyInvalid(detail, str(err.get("failed_generation") or ""))
        if status == 429 or status == 413 or status >= 500:
            headers = response.headers
            wait = parse_wait(headers.get("retry-after"))
            if wait is None:
                wait = parse_wait(
                    headers.get("x-ratelimit-reset-tokens")
                    or headers.get("x-ratelimit-reset-requests")
                )
            raise ProviderError(
                "rate_limited" if status in (429, 413) else "outage",
                detail,
                retryable=True,
                retry_after=wait,
                # A 429 or 413 turns the request away before it runs. A 5xx may come after the
                # model generated (and the provider charged): its billing is unknown.
                billed=refusal_billed(status),
            )
        # A 400 (with any code) can come after generation: unknown, like every status not known
        # to turn the request away before it runs. Only a 404 here is certainly unbilled.
        raise ProviderError("invalid_request", detail, billed=refusal_billed(status))

    def lookup_cost(self, provider_request_id: str) -> Decimal | None:
        """The charge the provider recorded for a request; None when it cannot tell."""
        return None

    def discover_models(self) -> list[str]:
        return self.model_names(self._send("GET", self.endpoint + self.models_path, 10.0))

    def invoke(self, request: ModelRequest, attempt_id: UUID) -> ModelResult:
        path, body = self.build(request)
        started = time.monotonic()
        try:
            data = self._send("POST", self.endpoint + path, request.timeout_s, json=body)
        except ProviderError as e:
            # R-F F3: a model that does not accept the reasoning setting refuses the whole
            # request (HTTP 400 naming the parameter; a refused request is not billed). The
            # setting is dropped and the call sent once more, instead of failing the role.
            param = self.reasoning_param
            if e.kind != "invalid_request" or param is None or param not in body:
                raise
            if param not in str(e):
                raise
            body = {k: v for k, v in body.items() if k != param}
            data = self._send("POST", self.endpoint + path, request.timeout_s, json=body)
        latency = int((time.monotonic() - started) * 1000)
        try:
            text, request_id, model, raw = self.parse(data)
        except (KeyError, IndexError, TypeError) as e:
            raise ProviderTimeout("unexpected provider response shape") from e
        return ModelResult(
            text=text,
            parsed=parse_json(text),
            provider_request_id=request_id,
            resolved_model=model or request.model,
            raw_usage=raw,
            latency_ms=latency,
            finality="final" if raw else "pending",
            reported_cost=self.reported_cost(raw),
        )


def _effort(request: ModelRequest) -> str | None:
    r = request.reasoning
    return r.value if r and r.kind in ("effort", "adaptive") and r.value != "default" else None


class OpenAIAdapter(HttpAdapter):
    provider_type = "openai"
    default_endpoint = "https://api.openai.com/v1"
    reasoning_param = "reasoning"

    def build(self, request):
        body: dict[str, Any] = {
            "model": request.model,
            "input": request.messages,
            "max_output_tokens": request.max_output_tokens,
        }
        if effort := _effort(request):
            body["reasoning"] = {"effort": effort}
        if request.response_schema:
            body["text"] = {
                "format": {
                    "type": "json_schema",
                    "name": "role_output",
                    "schema": request.response_schema,
                    "strict": False,
                }
            }
        return "/responses", body

    def parse(self, data):
        text = "".join(
            part["text"]
            for item in data["output"]
            if item["type"] == "message"
            for part in item["content"]
            if part["type"] == "output_text"
        )
        return text, data.get("id"), data.get("model"), data.get("usage") or {}

    def normalize_usage(self, raw):
        cached = (raw.get("input_tokens_details") or {}).get("cached_tokens", 0)
        reasoning = (raw.get("output_tokens_details") or {}).get("reasoning_tokens", 0)
        return NormalizedUsage(
            raw["input_tokens"] - cached,
            cached,
            0,
            raw["output_tokens"],
            reasoning,
            "subset" if reasoning else "none",
        )


class AnthropicAdapter(HttpAdapter):
    provider_type = "anthropic"
    default_endpoint = "https://api.anthropic.com"
    reasoning_kinds = ("adaptive", "effort")
    models_path = "/v1/models"

    def headers(self):
        return {"x-api-key": self._key or "", "anthropic-version": "2023-06-01"}

    def build(self, request):
        system = "\n\n".join(m["content"] for m in request.messages if m["role"] == "system")
        body: dict[str, Any] = {
            "model": request.model,
            "max_tokens": request.max_output_tokens,
            "system": system,
            "messages": [m for m in request.messages if m["role"] != "system"],
        }
        output: dict[str, Any] = {}
        if request.reasoning and request.reasoning.kind == "adaptive":
            body["thinking"] = {"type": "adaptive"}
        if effort := _effort(request):
            output["effort"] = effort
        if request.response_schema:
            schema = without(request.response_schema, ANTHROPIC_UNSUPPORTED)
            output["format"] = {"type": "json_schema", "schema": schema}
        if output:
            body["output_config"] = output
        return "/v1/messages", body

    def parse(self, data):
        text = "".join(b["text"] for b in data["content"] if b["type"] == "text")
        return text, data.get("id"), data.get("model"), data.get("usage") or {}

    def normalize_usage(self, raw):
        # thinking tokens are billed inside output_tokens and not itemised
        return NormalizedUsage(
            raw["input_tokens"],
            raw.get("cache_read_input_tokens") or 0,
            raw.get("cache_creation_input_tokens") or 0,
            raw["output_tokens"],
            0,
            "none",
        )


def gemini_schema(schema: dict) -> dict:
    """Gemini's responseSchema is an OpenAPI subset: inline $ref, drop unsupported keywords."""
    defs = schema.get("$defs", {})
    keep = {"type", "format", "description", "enum", "required", "minItems", "maxItems", "nullable"}

    def walk(node: dict) -> dict:
        if "$ref" in node:
            return walk(defs[node["$ref"].rsplit("/", 1)[-1]])
        out = {k: v for k, v in node.items() if k in keep}
        if "const" in node:
            out |= {"type": "string", "enum": [node["const"]]}
        if "properties" in node:
            out["properties"] = {k: walk(v) for k, v in node["properties"].items()}
        if "items" in node:
            out["items"] = walk(node["items"])
        if "anyOf" in node:
            options = [o for o in node["anyOf"] if o.get("type") != "null"]
            if len(options) == 1:
                out |= walk(options[0])
            else:
                out["anyOf"] = [walk(o) for o in options]
            if len(options) < len(node["anyOf"]):
                out["nullable"] = True
        return out

    return walk(schema)


class GoogleAdapter(HttpAdapter):
    provider_type = "google"
    default_endpoint = "https://generativelanguage.googleapis.com"
    reasoning_kinds = ("tokens",)
    models_path = "/v1beta/models"
    separate_reasoning = True

    def headers(self):
        return {"x-goog-api-key": self._key or ""}

    def build(self, request):
        config: dict[str, Any] = {"maxOutputTokens": request.max_output_tokens}
        r = request.reasoning
        if r and r.kind == "tokens" and r.value != "default":
            config["thinkingConfig"] = {"thinkingBudget": int(r.value)}
        if request.response_schema:
            config["responseMimeType"] = "application/json"
            config["responseSchema"] = gemini_schema(request.response_schema)
        system = [{"text": m["content"]} for m in request.messages if m["role"] == "system"]
        contents = [
            {
                "role": "model" if m["role"] == "assistant" else "user",
                "parts": [{"text": m["content"]}],
            }
            for m in request.messages
            if m["role"] != "system"
        ]
        body: dict[str, Any] = {"contents": contents, "generationConfig": config}
        if system:
            body["systemInstruction"] = {"parts": system}
        return f"/v1beta/models/{request.model}:generateContent", body

    def parse(self, data):
        parts = data["candidates"][0]["content"]["parts"]
        text = "".join(p.get("text", "") for p in parts if not p.get("thought"))
        return (
            text,
            data.get("responseId"),
            data.get("modelVersion"),
            data.get("usageMetadata") or {},
        )

    def normalize_usage(self, raw):
        cached = raw.get("cachedContentTokenCount", 0)
        thoughts = raw.get("thoughtsTokenCount", 0)
        return NormalizedUsage(
            raw["promptTokenCount"] - cached,
            cached,
            0,
            raw.get("candidatesTokenCount", 0),
            thoughts,
            "separate" if thoughts else "none",
        )

    def model_names(self, data):
        return [m["name"].removeprefix("models/") for m in data["models"]]


class ChatAdapter(HttpAdapter):
    """OpenAI-compatible chat completions."""

    def build(self, request):
        body: dict[str, Any] = {
            "model": request.model,
            "messages": request.messages,
            "max_tokens": request.max_output_tokens,
        }
        if request.response_schema:
            body["response_format"] = {
                "type": "json_schema",
                "json_schema": {"name": "role_output", "schema": request.response_schema},
            }
        return "/chat/completions", body

    def parse(self, data):
        text = data["choices"][0]["message"]["content"] or ""
        return text, data.get("id"), data.get("model"), data.get("usage") or {}

    def normalize_usage(self, raw):
        cached = (raw.get("prompt_tokens_details") or {}).get("cached_tokens", 0)
        reasoning = (raw.get("completion_tokens_details") or {}).get("reasoning_tokens", 0)
        return NormalizedUsage(
            raw["prompt_tokens"] - cached,
            cached,
            0,
            raw["completion_tokens"],
            reasoning,
            "subset" if reasoning else "none",
        )


class CustomAdapter(ChatAdapter):
    provider_type = "custom"
    needs_key = False


class OpenRouterAdapter(ChatAdapter):
    provider_type = "openrouter"
    default_endpoint = "https://openrouter.ai/api/v1"
    reasoning_param = "reasoning"

    def build(self, request):
        path, body = super().build(request)
        if effort := _effort(request):
            body["reasoning"] = {"effort": effort}
        # never switch venue silently
        body["provider"] = {"allow_fallbacks": False}
        body["usage"] = {"include": True}
        return path, body

    def reported_cost(self, raw):
        value = raw.get("cost")
        return None if value is None else Decimal(str(value))

    def lookup_cost(self, provider_request_id):
        try:
            data = self._send(
                "GET",
                self.endpoint + "/generation",
                10.0,
                parse_float=Decimal,
                params={"id": provider_request_id},
            )
            record = data["data"]
            if record["id"] != provider_request_id or record["total_cost"] is None:
                return None
            return Decimal(record["total_cost"])
        except (ProviderError, ProviderTimeout, KeyError, TypeError):
            return None


# Groq model ids that accept `reasoning_effort` low/medium/high. Needs verification against the
# real API: Groq documents the parameter for its `openai/gpt-oss-*` models. The fixture catalog's
# demo model keeps the control it always had. Mirrors storage::providers::model_reasoning.
GROQ_EFFORT_PREFIX = "openai/gpt-oss"
GROQ_EFFORT_MODELS = frozenset({"groq-reasoning-demo"})


def groq_accepts_effort(model: str) -> bool:
    return model.startswith(GROQ_EFFORT_PREFIX) or model in GROQ_EFFORT_MODELS


class GroqAdapter(ChatAdapter):
    provider_type = "groq"
    default_endpoint = "https://api.groq.com/openai/v1"
    reasoning_param = "reasoning_effort"

    def build(self, request):
        path, body = super().build(request)
        body["max_completion_tokens"] = body.pop("max_tokens")
        # Reasoning is a property of the model on Groq: an unknown model gets no
        # `reasoning_effort`, whatever the profile says (it is not a reason to fail the route).
        effort = _effort(request)
        if effort and groq_accepts_effort(request.model):
            body["reasoning_effort"] = effort
        return path, body


class OllamaAdapter(HttpAdapter):
    provider_type = "ollama"
    default_endpoint = "http://ollama:11434"
    reasoning_kinds = ("toggle",)
    needs_key = False
    models_path = "/api/tags"

    def build(self, request):
        body: dict[str, Any] = {
            "model": request.model,
            "messages": request.messages,
            "stream": False,
            "options": {"num_predict": request.max_output_tokens},
        }
        r = request.reasoning
        if r and r.kind == "toggle" and r.value != "default":
            body["think"] = r.value == "enabled"
        if request.response_schema:
            body["format"] = request.response_schema
        return "/api/chat", body

    def parse(self, data):
        raw = {
            k: data[k]
            for k in ("prompt_eval_count", "eval_count", "total_duration", "eval_duration")
            if k in data
        }
        if "eval_count" not in raw:
            raw = {}
        return data["message"]["content"], None, data.get("model"), raw

    def normalize_usage(self, raw):
        return NormalizedUsage(raw.get("prompt_eval_count", 0), 0, 0, raw["eval_count"], 0, "none")

    def reported_cost(self, raw):
        # local inference has no provider charge; its time is recorded as latency
        return Decimal(0) if raw else None

    def model_names(self, data):
        return [m["name"] for m in data["models"]]


ADAPTERS: dict[str, type[HttpAdapter]] = {
    cls.provider_type: cls
    for cls in (
        OpenAIAdapter,
        AnthropicAdapter,
        GoogleAdapter,
        OpenRouterAdapter,
        OllamaAdapter,
        GroqAdapter,
        CustomAdapter,
    )
}
