"""Owner: BE-MARKET. Vendor news for the News analyst on a Market run.

The desk reads de-duplicated, fresh, allowlisted Alpaca news through
`GET /internal/v1/market/news` (several syndicated headlines about one story count once).

* A vendor headline is not an issuer release. The label stays verbatim: `vendor_reported` in data
  and "vendor-reported" in the event text. Nothing here ever says a release was verified unless
  the desk itself marked the event issuer-confirmed (no such source exists yet).
* News text is untrusted. It reaches a model only inside an `<untrusted-evidence>` block, as
  escaped JSON, with the headline cut to `MAX_HEADLINE_CHARS`; it is never an instruction.

Wired into the graph (FIX-MKT2, FIX3-NEWS): on a run whose context says `run_source = "market"`,
the News analyst's context gets `news_block`s from `fetch` instead of fixture evidence
(`stories_for`), limited by the graph to the stories pinned in the run's own snapshot. The desk
resumes the research worker for every Market run (with its profiles pinned at start); the News
analyst is the only role that calls a model there, and its output is commentary only (the server
built the proposal, or abstained the run, at start). None of this has run against the real Alpaca
news API.
"""

import json
from datetime import datetime
from typing import Literal
from uuid import UUID

from pydantic import Field

from research_worker.models import Model

MAX_HEADLINE_CHARS = 500
MAX_SOURCES = 20
VENDOR_LABEL = "vendor-reported"
ISSUER_LABEL = "issuer-confirmed"


class MarketNewsEvent(Model):
    symbol: str
    verification: Literal["vendor_reported", "issuer_confirmed"]
    confirmed: bool
    item_count: int = Field(ge=1)
    first_published_at: datetime
    headline: str
    sources: list[str]
    evidence_ref: str
    syndicated_copies: list[str]


class MarketNews(Model):
    symbol: str
    as_of: datetime
    untrusted_text: Literal[True]
    events: list[MarketNewsEvent]


def label(event: MarketNewsEvent) -> str:
    """The verification label, verbatim. Issuer-confirmed only when the desk says both."""
    if event.verification == "issuer_confirmed" and event.confirmed:
        return ISSUER_LABEL
    return VENDOR_LABEL


def _bounded(text: str, limit: int) -> str:
    return " ".join(text.split())[:limit]


def _quote_attr(text: str) -> str:
    return (
        text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")
    )


def news_block(event: MarketNewsEvent) -> str:
    """The event as quoted, escaped, length-bounded data for a model's context."""
    data = {
        "symbol": event.symbol,
        "verification": event.verification,
        "label": label(event),
        "headlines_counted_once": event.item_count,
        "first_published_at": event.first_published_at.isoformat(),
        "headline": _bounded(event.headline, MAX_HEADLINE_CHARS),
        "sources": [_bounded(s, 100) for s in event.sources[:MAX_SOURCES]],
    }
    body = json.dumps(data, sort_keys=True, ensure_ascii=False)
    # escaping keeps the data from closing its own block
    body = body.replace("&", "\\u0026").replace("<", "\\u003c").replace(">", "\\u003e")
    ref = _quote_attr(event.evidence_ref)
    return f'<untrusted-evidence ref="{ref}">\n{body}\n</untrusted-evidence>'


def event_text(event: MarketNewsEvent) -> str:
    """The News analyst's transcript line for one story. Never claims a verified release for a
    vendor item."""
    count = event.item_count
    copies = "headline" if count == 1 else f"{count} headlines, counted once"
    if label(event) == ISSUER_LABEL:
        return f"{event.symbol}: issuer-confirmed release ({copies})."
    return f"{event.symbol}: {VENDOR_LABEL} news ({copies}); not confirmed by the issuer."


def fetch(api: object, tenant_id: UUID, account_id: UUID, symbol: str) -> MarketNews:
    """Reads the desk's market news for `symbol` through the internal API."""
    data = api._call(  # type: ignore[attr-defined]
        "GET",
        "/market/news",
        tenant_id,
        params={"account_id": str(account_id), "symbol": symbol},
    )
    return MarketNews.model_validate(data)


def stories_for(api: object, ctx: object, role: str) -> list[MarketNewsEvent]:
    """The vendor stories a role sees on a Market run: the News analyst's only, for the run's own
    symbol and account. Fixture runs and every other role get none."""
    if role != "news_analyst" or not getattr(ctx, "is_market", False):
        return []
    news = fetch(api, ctx.tenant_id, ctx.account_id, ctx.market_symbol)  # type: ignore[attr-defined]
    return [e for e in news.events if e.symbol == news.symbol]
