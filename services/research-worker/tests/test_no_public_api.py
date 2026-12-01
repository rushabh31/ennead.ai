"""The research worker reaches the desk only through /internal/v1, never the public /v1 API."""

import ast
from pathlib import Path
from uuid import uuid4

import httpx

from research_worker import api_client
from research_worker.api_client import InternalApi

SOURCE = Path(api_client.__file__)


def _string_pieces(tree: ast.AST) -> list[str]:
    out = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            out.append(node.value)
    return out


def test_api_client_source_never_builds_a_public_v1_path() -> None:
    pieces = _string_pieces(ast.parse(SOURCE.read_text()))
    bad = [p for p in pieces if p.startswith(("/v1", "v1/")) or "/v1/" in p]
    assert bad == []
    # the only "v1" in a path is the internal base
    assert "/internal/v1" in pieces


def test_every_request_goes_under_internal_v1() -> None:
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append(request.url.path)
        return httpx.Response(200, json={})

    api = InternalApi("http://desk.test/", "token")
    base = api._client.base_url
    api._client = httpx.Client(base_url=base, transport=httpx.MockTransport(handler))
    tenant, run = uuid4(), uuid4()
    api.heartbeat("w-1", "fixture")
    api._call("GET", f"/runs/{run}/context", tenant)
    api._call("POST", f"/runs/{run}/abstain", tenant, {})
    assert seen
    assert all(p.startswith("/internal/v1/") for p in seen), seen
    assert not any(p.startswith("/v1/") for p in seen)
