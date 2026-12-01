"""Owner: task E. Usage cost (spec ch. 11): the buckets are mutually exclusive."""

import json
from decimal import ROUND_UP, Decimal
from pathlib import Path

from research_worker.gateway.base import NormalizedUsage, Tariff

MILLION = Decimal(1_000_000)


def cost(n: NormalizedUsage, t: Tariff) -> Decimal:
    """numeric.json#usage_cost. Subset reasoning is already inside `output`."""
    total = (
        n.uncached_input * t.uncached_input_per_million
        + n.cached_input * t.cached_input_per_million
        + n.cache_write * t.cache_write_per_million
        + n.output * t.output_per_million
    )
    if n.reasoning_billing == "separate":
        rate = t.reasoning_per_million
        total += n.reasoning * (t.output_per_million if rate is None else rate)
    return total / MILLION


def wire(amount: Decimal) -> Decimal:
    """Contract decimals carry at most 8 places; round money up, never down to zero."""
    exponent = amount.as_tuple().exponent
    if isinstance(exponent, int) and exponent < -8:
        return amount.quantize(Decimal("0.00000001"), rounding=ROUND_UP)
    return amount


def load_price_table(path: Path) -> dict[tuple[str, str], Tariff]:
    """Operator-supplied prices:
    `{"price_table_version": v, "routes": [{"provider", "model", "<bucket>_per_million"...}]}`.
    No prices are built in: a route without one reserves the per-call cap and settles pending."""
    data = json.loads(path.read_text("utf-8"))
    table = {}
    for route in data["routes"]:
        provider, model = route.pop("provider"), route.pop("model")
        table[(provider, model)] = Tariff(
            price_table_version=data["price_table_version"],
            **{name: Decimal(value) for name, value in route.items()},
        )
    return table
