"""Tiny client for the throwaway real-run stack: cookie session kept in $REAL_RUN_DIR/cookies.txt."""
import http.cookiejar, json, os, sys, urllib.error, urllib.parse, urllib.request, uuid

RUN = os.environ.get("REAL_RUN_DIR") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", ".stack-state", "real-run")
BASE = open(os.path.join(RUN, "base_url")).read().strip()
jar = http.cookiejar.LWPCookieJar(os.path.join(RUN, "cookies.txt"))
if os.path.exists(jar.filename):
    jar.load(ignore_discard=True, ignore_expires=True)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), NoRedirect)


def call(method, path, body=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(BASE + path, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    if method != "GET":
        req.add_header("Idempotency-Key", str(uuid.uuid4()))
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with opener.open(req, timeout=30) as r:
            raw = r.read()
            out = r.status, (json.loads(raw) if raw else None)
    except urllib.error.HTTPError as e:
        raw = e.read()
        try:
            out = e.code, json.loads(raw)
        except ValueError:
            out = e.code, raw.decode(errors="replace")
    jar.save(ignore_discard=True, ignore_expires=True)
    return out


def sign_in():
    token = open(os.path.join(RUN, "setup_token")).read().strip()
    status, _ = call("GET", "/setup?token=" + urllib.parse.quote(token))
    return status


if __name__ == "__main__":
    # desk.py METHOD PATH [json-body]
    m, p = sys.argv[1], sys.argv[2]
    b = json.loads(sys.argv[3]) if len(sys.argv) > 3 else None
    s, r = call(m, p, b)
    print(s, json.dumps(r, indent=1)[:6000] if not isinstance(r, str) else r[:2000])
