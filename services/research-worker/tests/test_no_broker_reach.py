"""Live readiness P7a: the research worker holds no broker secret and cannot reach a broker host.

The worker's only effects go through `/internal/v1`; it has no Alpaca key and no path to the live
order or stub hosts. Nothing here contacts a real host: every HTTP call is a respx mock that must
see zero requests.
"""

import ast
import os
from pathlib import Path

import httpx
import pytest
import respx

import research_worker
from research_worker import config
from research_worker.gateway import providers
from research_worker.gateway.providers import HttpAdapter, ProviderError

SRC = Path(research_worker.__file__).parent

BROKER_NAMES = ("ALPACA", "APCA", "BROKER", "LIVE_KEY", "LIVE_SECRET")

# The live and paper order hosts, the live data host and a loopback stub (any port).
BROKER_URLS = [
    "https://api.alpaca.markets/v2/orders",
    "https://paper-api.alpaca.markets/v2/orders",
    "https://data.alpaca.markets/v2/stocks/AAPL/bars",
    "https://api.alpaca.markets.evil.example/v2/orders",
    "https://evil.example/api.alpaca.markets",
]

# A stub of the live host runs on a loopback IP literal (testkit builds only).
STUB_URLS = [
    "http://127.0.0.1:41999/v2/orders",
    "http://[::1]:41999/v2/orders",
]


def _env_names_read(tree: ast.AST) -> set[str]:
    """Every string literal passed to os.environ / os.getenv in a module."""
    names: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Call) and node.args:
            func = ast.unparse(node.func)
            if func in ("os.environ.get", "os.getenv", "environ.get", "getenv"):
                arg = node.args[0]
                if isinstance(arg, ast.Constant) and isinstance(arg.value, str):
                    names.add(arg.value)
                elif isinstance(arg, ast.JoinedStr):
                    names.add(ast.unparse(arg))
        if (
            isinstance(node, ast.Subscript)
            and ast.unparse(node.value) in ("os.environ", "environ")
            and isinstance(node.slice, ast.Constant)
            and isinstance(node.slice.value, str)
        ):
            names.add(node.slice.value)
    return names


def test_research_env_has_no_broker_secrets(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    # The environment variables the worker's source reads are a closed set with no broker name.
    read: set[str] = set()
    for path in SRC.rglob("*.py"):
        read |= _env_names_read(ast.parse(path.read_text("utf-8")))
    assert read, "the scan found no environment reads at all: it is not looking"
    offending = sorted(n for n in read if any(b in n.upper() for b in BROKER_NAMES))
    assert offending == []

    # Settings carries no broker field, and the broker variables are never read into it.
    fields = {f for f in config.Settings.__dataclass_fields__}
    assert not [f for f in fields if any(b in f.upper() for b in BROKER_NAMES)]
    token = tmp_path / "token"
    token.write_text("service-token", "utf-8")
    monkeypatch.setenv("DESK_SERVICE_TOKEN_FILE", str(token))
    monkeypatch.setenv("DESK_API_URL", "http://desk.test")
    monkeypatch.setenv("DESK_RESEARCH_DSN", "postgres://localhost/postgres")
    monkeypatch.setenv("DESK_ALPACA_LIVE_KEY_ID_FILE", "/run/secrets/alpaca_live_key_id")
    monkeypatch.setenv("DESK_ALPACA_LIVE_SECRET_FILE", "/run/secrets/alpaca_live_secret")
    monkeypatch.setenv("DESK_LIVE_TRADING", "enabled")
    monkeypatch.setenv("DESK_ALPACA_LIVE_BASE_URL", "http://127.0.0.1:41999")
    settings = config.load_settings()
    blob = repr(settings)
    assert "alpaca" not in blob.lower()
    # The only keys the worker resolves are DESK_MODEL_KEY_<provider> for a model provider: a
    # broker-named variable is never consulted, whichever provider name is asked for.
    monkeypatch.setenv("DESK_MODEL_KEY_ALPACA", "must-never-be-read")
    monkeypatch.setenv("APCA_API_KEY_ID", "must-never-be-read")
    for provider in ("openai", "anthropic", "groq", "ollama"):
        monkeypatch.delenv(f"DESK_MODEL_KEY_{provider.upper()}", raising=False)
        assert providers.resolve_key(provider, "vault:x") != "must-never-be-read"
    assert os.environ.get("DESK_MODEL_KEY_ALPACA") == "must-never-be-read"


@pytest.mark.parametrize("url", BROKER_URLS)
def test_research_http_client_refuses_alpaca_and_stub_hosts(
    url: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    # 1. Fixture provider, no egress: every outbound call is refused before any request is made.
    monkeypatch.delenv(providers.EGRESS_ENV, raising=False)
    adapter = providers.OpenAIAdapter(None, "model-key", egress_allowed=False)
    with respx.mock(assert_all_called=False) as mock:
        route = mock.route().mock(return_value=httpx.Response(200, json={}))
        with pytest.raises(ProviderError) as refused:
            adapter._send("POST", url, 1.0, json={})
        assert refused.value.kind == "egress_disabled"
        assert route.call_count == 0

    # 2. Egress on with a model key: a broker host is not a model host, so the key is refused
    # for it before any request is made (the Alpaca hosts for certain).
    adapter = providers.OpenAIAdapter(None, "model-key", egress_allowed=True)
    assert adapter.key_refusal(url) is not None
    with respx.mock(assert_all_called=False) as mock:
        route = mock.route().mock(return_value=httpx.Response(200, json={}))
        with pytest.raises(ProviderError) as refused:
            adapter._send("POST", url, 1.0, json={})
        assert refused.value.kind == "forbidden_endpoint"
        assert route.call_count == 0


def _all_subclasses(cls: type) -> list[type]:
    out: list[type] = []
    for sub in cls.__subclasses__():
        out.append(sub)
        out.extend(_all_subclasses(sub))
    return out


@pytest.mark.parametrize("url", STUB_URLS)
def test_stub_host_is_refused_when_egress_is_off_and_noted_when_it_is_on(url: str) -> None:
    # Egress off (the fixture provider and the default): nothing leaves, stub host included.
    adapter = providers.OpenAIAdapter(None, "model-key", egress_allowed=False)
    with respx.mock(assert_all_called=False) as mock:
        route = mock.route().mock(return_value=httpx.Response(200, json={}))
        with pytest.raises(ProviderError) as refused:
            adapter._send("POST", url, 1.0, json={})
        assert refused.value.kind == "egress_disabled"
        assert route.call_count == 0
    # FINDING (reported, not hidden): with model egress ON the model client lets a loopback host
    # through (`LOCAL_HOSTS`, for a local model server). A loopback stub of the Alpaca live host is
    # therefore not refused by the host check here; what protects it is that this worker holds no
    # broker credential (test above) and no code path builds an order request.
    on = providers.OpenAIAdapter(None, "model-key", egress_allowed=True)
    assert on.key_refusal(url) is None


def test_every_http_adapter_refuses_the_alpaca_hosts() -> None:
    concrete = [c for c in _all_subclasses(HttpAdapter) if hasattr(c, "provider_type")]
    assert len(concrete) >= 5
    for cls in concrete:
        adapter = cls(None, "model-key", egress_allowed=True)
        for url in BROKER_URLS[:3]:
            assert adapter.key_refusal(url), (cls.__name__, url)
