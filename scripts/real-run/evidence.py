#!/usr/bin/env python3
"""The durable paper evidence database: which database `stack.sh up` uses, and the closed-trade report.

    evidence.py plan      prints "<db> <step> ...": what `up` must do (used by stack.sh)
    evidence.py [db]      prints every closed Market paper trade in <db> (default desk_paper_evidence)

Durable mode is opt-in: REAL_RUN_DB=<name>, or REAL_RUN_EVIDENCE=1 for desk_paper_evidence. Without either,
`up` makes a throwaway desk_it_paper_<time> database as before. Fixture runs (run_source = 'fixture') are never
evidence; the report reads Market runs only. Paper only; Alpaca live has never been exercised for real.
"""
import os, re, subprocess, sys, time

EVIDENCE_DB = "desk_paper_evidence"
SQL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "evidence.sql")


def db_name(env, stamp):
    """(name, durable). The name reaches createdb, psql and URLs, so only a plain identifier passes."""
    name = env.get("REAL_RUN_DB") or (EVIDENCE_DB if env.get("REAL_RUN_EVIDENCE") == "1" else "")
    durable = bool(name)
    name = name or f"desk_it_paper_{stamp}"
    if not re.fullmatch(r"[a-z_][a-z0-9_]{0,62}", name):
        raise ValueError(f"unsafe database name: {name!r}")
    if name in ("desk_dev", "postgres", "template0", "template1"):  # only dev-db.sh writes desk_dev
        raise ValueError(f"reserved database name: {name!r}")
    return name, durable


def db_steps(durable, exists):
    """Create a new database; reuse a durable one with a new setup token. Migrate (and --seed, which deskctl
    applies once: R-1042 is never seeded twice) runs every time, so a reused database migrates forward."""
    if not exists:
        return ["create", "migrate"]
    if not durable:
        raise ValueError("a throwaway database with this name already exists")
    return ["migrate", "token"]


def psql(db, *args):
    out = subprocess.run(["psql", "-X", "-v", "ON_ERROR_STOP=1", "-h", "localhost", "-d", db, *args], capture_output=True, text=True)
    if out.returncode:
        sys.exit(out.stderr.strip() or f"psql failed on {db}")
    return out.stdout


if __name__ == "__main__":
    if sys.argv[1:2] == ["plan"]:
        db, durable = db_name(os.environ, time.strftime("%H%M%S"))
        exists = psql("postgres", "-At", "-c", f"select 1 from pg_database where datname = '{db}'").strip() == "1"
        print(db, *db_steps(durable, exists))
    else:
        db = sys.argv[1] if len(sys.argv) > 1 else EVIDENCE_DB
        db_name({"REAL_RUN_DB": db}, "")  # validate
        print(psql(db, "-f", SQL), end="")
