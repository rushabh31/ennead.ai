"""Read-only helper for the REAL Alpaca paper API. Keys are read from deploy/secrets by path and never printed."""
import json, os, ssl, urllib.parse, urllib.request

ROOT = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
SEC = os.path.join(ROOT, "deploy", "secrets")
PAPER = "https://paper-api.alpaca.markets/v2/"
DATA = "https://data.alpaca.markets/v2/"
# python.org builds on macOS ship without a CA bundle: use the system one when it is there.
TLS = ssl.create_default_context(cafile="/etc/ssl/cert.pem" if os.path.exists("/etc/ssl/cert.pem") else None)


def _headers():
    return {
        "APCA-API-KEY-ID": open(os.path.join(SEC, "alpaca_key_id")).read().strip(),
        "APCA-API-SECRET-KEY": open(os.path.join(SEC, "alpaca_secret")).read().strip(),
    }


def get(path, base=PAPER, **params):
    url = base + path + ("?" + urllib.parse.urlencode(params) if params else "")
    with urllib.request.urlopen(urllib.request.Request(url, headers=_headers()), timeout=20, context=TLS) as r:
        return json.loads(r.read())


def pick_symbol(lo="49.50", hi="50.05", max_spread="0.04"):
    """A liquid ticker whose ask is in (lo, hi] right now, so a buy limit at hi is marketable.
    Returns (symbol, bid, ask, day_volume) or None. Prices compared as Decimal."""
    from decimal import Decimal as D

    lo, hi, max_spread = D(lo), D(hi), D(max_spread)
    assets = [
        a["symbol"]
        for a in get("assets", status="active", asset_class="us_equity")
        if a.get("tradable") and a.get("exchange") in ("NYSE", "NASDAQ") and a["symbol"].isalpha()
    ]
    best = None
    for i in range(0, len(assets), 200):
        snaps = get("stocks/snapshots", base=DATA, symbols=",".join(assets[i : i + 200]), feed="iex")
        for sym, s in snaps.items():
            q, day = (s or {}).get("latestQuote") or {}, (s or {}).get("dailyBar") or {}
            if not q.get("ap") or not q.get("bp"):
                continue
            ask, bid, vol = D(str(q["ap"])), D(str(q["bp"])), int(day.get("v") or 0)
            if lo < ask <= hi and D(0) < ask - bid <= max_spread and (best is None or vol > best[3]):
                best = (sym, bid, ask, vol)
    return best


if __name__ == "__main__":
    c = get("clock")
    print({k: c[k] for k in ("is_open", "next_open", "next_close")})
    print("positions", len(get("positions")), "open orders", len(get("orders", status="open")))
    print("pick", pick_symbol())
