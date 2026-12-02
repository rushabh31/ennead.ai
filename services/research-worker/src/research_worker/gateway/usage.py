"""Owner: task E. Usage cost (spec ch. 11): the buckets are mutually exclusive."""

import json
from dataclasses import fields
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


class PriceTableError(ValueError):
    """The operator's price table cannot be read; the message names the bad entry."""


def load_price_table(path: Path) -> dict[tuple[str, str], Tariff]:
    """Operator-supplied prices:
    `{"price_table_version": v, "routes": [{"provider", "model", "<bucket>_per_million"...}]}`.
    No prices are built in: a route without one reserves the per-call cap and settles pending.
    Numbers are read as Decimal, never float."""
    try:
        data = json.loads(path.read_text("utf-8"), parse_float=Decimal)
        version = data["price_table_version"]
        routes = data["routes"]
    except (OSError, ValueError, KeyError, TypeError) as e:
        raise PriceTableError(f"price table {path}: unreadable ({type(e).__name__}: {e})") from e
    buckets = {f.name for f in fields(Tariff)} - {"price_table_version"}
    table = {}
    for n, route in enumerate(routes):
        where = f"price table {path}, routes[{n}]"
        try:
            route = dict(route)
            provider, model = route.pop("provider"), route.pop("model")
        except (KeyError, TypeError) as e:
            raise PriceTableError(f"{where}: needs provider and model") from e
        for name, value in route.items():
            if name not in buckets:
                raise PriceTableError(f"{where} ({provider}/{model}): unknown key {name!r}")
            if isinstance(value, bool) or not isinstance(value, int | Decimal | str):
                raise PriceTableError(f"{where} ({provider}/{model}): {name} is not a number")
            try:
                price = Decimal(value)
            except ArithmeticError as e:
                raise PriceTableError(
                    f"{where} ({provider}/{model}): {name}={value!r} is not a decimal"
                ) from e
            if not price.is_finite() or price < 0:
                raise PriceTableError(
                    f"{where} ({provider}/{model}): {name}={value!r} must be a finite price "
                    "of zero or more"
                )
            route[name] = price
        try:
            table[(provider, model)] = Tariff(price_table_version=version, **route)
        except TypeError as e:
            raise PriceTableError(f"{where} ({provider}/{model}): {e}") from e
    return table
