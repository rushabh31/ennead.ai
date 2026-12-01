"""Owner: task E. Leased research jobs (desk.research_job).

The worker role may only SELECT and UPDATE this table; the Rust side enqueues. Jobs of one run
are processed one at a time in insertion order, and every write is fenced by the lease epoch.
"""

from dataclasses import dataclass
from uuid import UUID

from psycopg.rows import dict_row
from psycopg_pool import ConnectionPool

MAX_ATTEMPTS = 5

_REAP = """
UPDATE desk.research_job
   SET status = 'dead', last_error = coalesce(last_error, 'lease expired too many times')
 WHERE status = 'leased' AND lease_expires_at < now() AND attempts >= %s
"""

_LEASE = """
UPDATE desk.research_job
   SET status = 'leased', lease_owner = %(owner)s, lease_epoch = lease_epoch + 1,
       lease_expires_at = now() + make_interval(secs => %(lease)s), attempts = attempts + 1
 WHERE job_id = (
        SELECT j.job_id FROM desk.research_job j
         WHERE ((j.status = 'pending' AND j.next_attempt_at <= now())
             OR (j.status = 'leased' AND j.lease_expires_at < now()))
           AND NOT EXISTS (
                SELECT 1 FROM desk.research_job e
                 WHERE e.tenant_id = j.tenant_id AND e.run_id = j.run_id
                   AND e.job_id < j.job_id AND e.status IN ('pending', 'leased'))
         ORDER BY j.job_id
         LIMIT 1
         FOR UPDATE SKIP LOCKED)
RETURNING job_id, tenant_id, run_id, kind, payload, lease_epoch
"""

_OWNED = """
 WHERE job_id = %(job_id)s AND status = 'leased'
   AND lease_owner = %(owner)s AND lease_epoch = %(epoch)s
"""


class BadJob(Exception):
    """The job can never succeed."""


@dataclass
class Job:
    job_id: int
    tenant_id: UUID
    run_id: UUID
    kind: str
    payload: dict
    lease_epoch: int


class JobQueue:
    def __init__(self, pool: ConnectionPool, worker_id: str, lease_s: int):
        self.pool = pool
        self.worker_id = worker_id
        self.lease_s = lease_s

    def lease_next(self) -> Job | None:
        with self.pool.connection() as conn, conn.cursor(row_factory=dict_row) as cur:
            cur.execute(_REAP, (MAX_ATTEMPTS,))
            cur.execute(_LEASE, {"owner": self.worker_id, "lease": self.lease_s})
            row = cur.fetchone()
        return Job(**row) if row else None

    def _update_owned(self, job: Job, assignments: str, **params: object) -> bool:
        """False when the lease was lost: someone else now owns the job."""
        query = f"UPDATE desk.research_job SET {assignments} {_OWNED}"
        values = {
            "job_id": job.job_id,
            "owner": self.worker_id,
            "epoch": job.lease_epoch,
            **params,
        }
        with self.pool.connection() as conn:
            return conn.execute(query.encode(), values).rowcount == 1

    def renew(self, job: Job) -> bool:
        return self._update_owned(
            job,
            "lease_expires_at = now() + make_interval(secs => %(lease)s)",
            lease=self.lease_s,
        )

    def mark_paid_call(self, job: Job) -> bool:
        """Recorded before a call that belongs to no run, so a retry never pays twice."""
        return self._update_owned(
            job, """payload = payload || '{"paid_call_started": true}'::jsonb"""
        )

    def tenants(self) -> list[UUID]:
        """Every tenant that has queued research."""
        with self.pool.connection() as conn:
            rows = conn.execute("SELECT DISTINCT tenant_id FROM desk.research_job").fetchall()
        return [row[0] for row in rows]

    def complete(self, job: Job) -> None:
        self._update_owned(job, "status = 'done', lease_expires_at = NULL, last_error = NULL")

    def fail(self, job: Job, error: str, retry_in_s: float | None) -> None:
        """Retry after `retry_in_s`, or fail permanently when it is None. Dead after 5 attempts."""
        if retry_in_s is None:
            self._update_owned(
                job,
                "status = 'failed', lease_expires_at = NULL, last_error = %(error)s",
                error=error[:2000],
            )
            return
        self._update_owned(
            job,
            "status = CASE WHEN attempts >= %(max)s THEN 'dead' ELSE 'pending' END, "
            "lease_expires_at = NULL, last_error = %(error)s, "
            "next_attempt_at = now() + make_interval(secs => %(delay)s::double precision)",
            max=MAX_ATTEMPTS,
            error=error[:2000],
            delay=retry_in_s,
        )
