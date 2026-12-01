"""Job queue against real Postgres, the worker loop, and settings."""

import time
import uuid

import psycopg
import pytest
from conftest import RUN_ID, TENANT, make_settings
from langgraph.checkpoint.memory import InMemorySaver
from psycopg_pool import ConnectionPool

from research_worker.cli import Worker, main, parser
from research_worker.config import load_settings
from research_worker.gateway.registry import Gateway
from research_worker.graph.build import compiled
from research_worker.jobs import JobQueue


@pytest.fixture
def pool(database):
    with psycopg.connect(database, autocommit=True) as conn:
        conn.execute("TRUNCATE desk.research_job RESTART IDENTITY")
    with ConnectionPool(database, min_size=1, max_size=4) as p:
        yield p


def enqueue(pool, kind="run.start", run_id=RUN_ID, payload="{}") -> None:
    with pool.connection() as conn:
        conn.execute(
            "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key, payload) "
            "VALUES (%s,%s,%s,%s,%s::jsonb)",
            (TENANT, run_id, kind, kind, payload),
        )


def row(pool, job_id: int):
    with pool.connection() as conn:
        return conn.execute(
            "SELECT status, attempts, last_error FROM desk.research_job WHERE job_id=%s", (job_id,)
        ).fetchone()


def test_lease_complete_and_fence(pool):
    enqueue(pool)
    a, b = JobQueue(pool, "a", 30), JobQueue(pool, "b", 30)
    job = a.lease_next()
    assert job and job.kind == "run.start" and job.lease_epoch == 1
    assert job.run_id == uuid.UUID(RUN_ID)
    assert b.lease_next() is None
    assert a.renew(job)
    a.complete(job)
    assert row(pool, job.job_id)[0] == "done"


def test_expired_lease_is_taken_over_and_old_owner_is_fenced(pool):
    enqueue(pool)
    a, b = JobQueue(pool, "a", 0), JobQueue(pool, "b", 30)
    old = a.lease_next()
    time.sleep(0.01)
    new = b.lease_next()
    assert old and new and new.lease_epoch == old.lease_epoch + 1
    a.complete(old)
    assert not a.renew(old)
    assert row(pool, new.job_id)[0] == "leased"


def test_jobs_of_one_run_are_serialized(pool):
    enqueue(pool, "run.start")
    enqueue(pool, "run.watch")
    enqueue(pool, "run.start", run_id=str(uuid.uuid4()))
    q = JobQueue(pool, "a", 30)
    first, second = q.lease_next(), q.lease_next()
    assert first and second and second.run_id != first.run_id
    assert q.lease_next() is None
    q.complete(first)
    third = q.lease_next()
    assert third and third.kind == "run.watch"


def test_retry_delay_then_dead_after_five_attempts(pool):
    enqueue(pool)
    q = JobQueue(pool, "a", 30)
    job = q.lease_next()
    assert job
    q.fail(job, "boom", 60)
    assert row(pool, job.job_id) == ("pending", 1, "boom")
    assert q.lease_next() is None
    for _ in range(4):
        with pool.connection() as conn:
            conn.execute("UPDATE desk.research_job SET next_attempt_at = now()")
        job = q.lease_next()
        assert job
        q.fail(job, "boom", 0)
    assert row(pool, job.job_id)[:2] == ("dead", 5)
    assert q.lease_next() is None


def test_crash_looping_job_goes_dead(pool):
    enqueue(pool)
    q = JobQueue(pool, "a", 0)
    for _ in range(5):
        assert q.lease_next()
        time.sleep(0.005)
    assert q.lease_next() is None
    assert row(pool, 1)[0] == "dead"


def test_permanent_failure(pool):
    enqueue(pool)
    q = JobQueue(pool, "a", 30)
    job = q.lease_next()
    assert job
    q.fail(job, "bad payload", None)
    assert row(pool, job.job_id)[0] == "failed"


def test_works_with_research_role_grants(pool):
    with pool.connection() as conn:
        if not conn.execute("SELECT 1 FROM pg_roles WHERE rolname='desk_research'").fetchone():
            pytest.skip("role desk_research does not exist on this cluster")
        conn.execute("GRANT USAGE ON SCHEMA desk TO desk_research")
        conn.execute("GRANT SELECT, UPDATE ON desk.research_job TO desk_research")
    enqueue(pool)
    with ConnectionPool(
        pool.conninfo, min_size=1, kwargs={"options": "-c role=desk_research"}
    ) as restricted:
        q = JobQueue(restricted, "r", 30)
        job = q.lease_next()
        assert job
        q.complete(job)
    assert row(pool, job.job_id)[0] == "done"


def test_worker_processes_queue(pool, desk, api):
    settings = make_settings()
    graph = compiled(InMemorySaver(), api=api, gateway=Gateway(api, settings))
    worker = Worker(settings, api, JobQueue(pool, settings.worker_id, settings.lease_s), graph)
    assert worker.run_once() is False
    enqueue(pool, "run.start")
    enqueue(pool, "run.resume", payload='{"disposition": "approved"}')
    enqueue(pool, "run.watch")
    enqueue(pool, "run.review")
    while worker.run_once():
        pass
    assert [row(pool, i)[0] for i in range(1, 5)] == ["done"] * 4
    assert len(desk.reviews) == 1
    worker.beat()
    assert desk.heartbeats[-1] == {"worker_id": "test-worker", "provider": "fixture"}


def test_worker_records_failures(pool, desk, api):
    settings = make_settings()
    graph = compiled(InMemorySaver(), api=api, gateway=Gateway(api, settings))
    worker = Worker(settings, api, JobQueue(pool, "w", 30), graph)
    desk.errors["context"] = (503, "UNAVAILABLE")
    enqueue(pool)
    assert worker.run_once()
    status, attempts, error = row(pool, 1)
    assert (status, attempts) == ("pending", 1)
    assert "UNAVAILABLE" in error
    enqueue(pool, "run.resume", run_id=str(uuid.uuid4()))
    assert worker.run_once()
    assert row(pool, 2)[0] == "failed"  # resume without a disposition can never succeed


def test_settings_from_environment(monkeypatch, tmp_path):
    token = tmp_path / "token"
    token.write_text("secret-token\n")
    password = tmp_path / "pw"
    password.write_text("p w\n")
    monkeypatch.delenv("DESK_RESEARCH_DSN", raising=False)
    monkeypatch.setenv("DESK_API_URL", "http://api:8080/")
    monkeypatch.setenv("DESK_SERVICE_TOKEN_FILE", str(token))
    monkeypatch.setenv("DESK_DB_HOST", "db")
    monkeypatch.setenv("DESK_DB_NAME", "desk")
    monkeypatch.setenv("DESK_DB_PASSWORD_FILE", str(password))
    monkeypatch.setenv("DESK_FIXTURES_DIR", str(tmp_path))
    s = load_settings()
    assert (s.api_url, s.service_token, s.provider) == (
        "http://api:8080",
        "secret-token",
        "fixture",
    )
    info = psycopg.conninfo.conninfo_to_dict(s.db_dsn)
    assert (info["host"], info["dbname"], info["user"], info["password"]) == (
        "db",
        "desk",
        "desk_research",
        "p w",
    )
    assert s.fixtures_dir == tmp_path and "secret-token" not in repr(s)
    monkeypatch.setenv("DESK_RESEARCH_DSN", "postgres://desk_research@localhost/x")
    assert psycopg.conninfo.conninfo_to_dict(load_settings().db_dsn)["password"] == "p w"


def test_cli_requires_provider():
    with pytest.raises(SystemExit):
        parser().parse_args([])
    assert callable(main)


def test_cli_once_with_empty_queue(pool, database, desk, monkeypatch, tmp_path):
    token = tmp_path / "token"
    token.write_text("test-token")
    monkeypatch.setenv("DESK_API_URL", "http://desk.test")
    monkeypatch.setenv("DESK_SERVICE_TOKEN_FILE", str(token))
    monkeypatch.setenv("DESK_RESEARCH_DSN", database)
    assert main(["--provider", "fixture", "--once"]) == 0
    assert desk.heartbeats
