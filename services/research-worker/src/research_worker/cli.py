"""Owner: task E. Entry point: heartbeat, lease a job, dispatch by kind."""

import argparse
import logging
import os
import signal
import threading
from dataclasses import replace
from typing import Any, Literal

from langchain_core.runnables import RunnableConfig
from langgraph.graph.state import CompiledStateGraph
from langgraph.types import Command
from psycopg_pool import ConnectionPool

from research_worker import position_agent
from research_worker.api_client import InternalApi
from research_worker.autonomy import dispatch as team
from research_worker.checkpoint import open_checkpointer
from research_worker.checks import run_check
from research_worker.config import Settings, load_settings
from research_worker.gateway.base import Abstain
from research_worker.gateway.registry import Gateway, uses_fixture
from research_worker.graph.build import Nodes, compiled
from research_worker.jobs import BadJob, Job, JobQueue
from research_worker.models import MonitorOutput, RunContext
from research_worker.position_agent import Chooser, ExitChoice
from research_worker.reconcile import reconcile_tenant

log = logging.getLogger(__name__)

HEARTBEAT_S = 10.0


# How often pending usage is settled. A receipt stays provisional while one of its run's attempts is
# pending, so this bounds how long a refused or timed-out call delays a final receipt. One cheap
# internal read per tenant when nothing is pending. `DESK_USAGE_RECONCILE_SECS` (10-3600) overrides.
def _reconcile_secs() -> float:
    raw = os.environ.get("DESK_USAGE_RECONCILE_SECS", "").strip()
    if not raw:
        return 60.0
    secs = float(raw)
    if not 10.0 <= secs <= 3600.0:
        raise ValueError("DESK_USAGE_RECONCILE_SECS must be 10-3600 seconds")
    return secs


RECONCILE_S = _reconcile_secs()
# the order in which a thread reaches its interrupts
STAGE = {"run.resume": 1, "run.watch": 2, "run.review": 3}
Outcome = Literal["done", "noop", "defer"]


def _awaiting(snapshot: Any) -> str | None:
    for item in snapshot.interrupts:
        return item.value["await"]
    return None


def execute_job(graph: CompiledStateGraph, job: Job) -> Outcome:
    """Advance the run's thread as far as this job allows."""
    if job.kind != "run.start" and job.kind not in STAGE:
        raise BadJob(f"unknown job kind {job.kind}")
    config: RunnableConfig = {
        "configurable": {"thread_id": str(job.run_id), "lease_epoch": job.lease_epoch}
    }

    def drive(value: Any) -> None:
        graph.invoke(value, config, durability="sync")

    snapshot = graph.get_state(config)
    started = bool(snapshot.values) or bool(snapshot.next)
    if job.kind == "run.start":
        if not started:
            drive({"tenant_id": str(job.tenant_id), "run_id": str(job.run_id)})
            return "done"
        if snapshot.next and _awaiting(snapshot) is None:
            drive(None)  # an earlier attempt stopped between nodes
            return "done"
    elif started:
        if job.kind == "run.resume":
            if "disposition" not in job.payload:
                raise BadJob("run.resume without a disposition")
            value = {"disposition": job.payload["disposition"]}
        else:
            event = "position.opened" if job.kind == "run.watch" else "position.closed"
            value = {"event": event}
        if snapshot.next and _awaiting(snapshot) is None:
            drive(None)
            snapshot = graph.get_state(config)
        awaiting = _awaiting(snapshot)
        if awaiting == job.kind:
            drive(Command(resume=value))
            return "done"
        if awaiting and STAGE[job.kind] > STAGE[awaiting]:
            return "defer"
    elif job.kind == "run.resume" and "disposition" not in job.payload:
        raise BadJob("run.resume without a disposition")
    log.info("job %s (%s) for run %s: nothing pending, no-op", job.job_id, job.kind, job.run_id)
    return "noop"


class Worker:
    def __init__(
        self,
        settings: Settings,
        api: InternalApi,
        queue: JobQueue,
        graph: CompiledStateGraph,
        gateway: Gateway | None = None,
    ):
        self.settings = settings
        self.api = api
        self.queue = queue
        self.graph = graph
        self.gateway = gateway or Gateway(api, settings)
        self.current: Job | None = None
        self._reconciled_at: float | None = None

    def reconcile_if_due(self) -> None:
        """Settle pending usage on startup and every `RECONCILE_S` seconds. Failures wait for the next."""
        now = self.gateway.clock()
        if self._reconciled_at is not None and now - self._reconciled_at < RECONCILE_S:
            return
        self._reconciled_at = now
        try:
            tenants = self.queue.tenants()
        except Exception as e:
            log.warning("usage reconciliation failed: %s", e, exc_info=True)
            return
        for tenant in tenants:
            try:
                reconcile_tenant(self.api, self.gateway, tenant)
            except Exception as e:
                log.warning("reconciliation of tenant %s failed: %s", tenant, e, exc_info=True)

    def beat(self) -> None:
        """Report liveness and keep the current lease. Failures are retried next beat."""
        try:
            job = self.current
            if job and not self.queue.renew(job):
                log.warning("lease of job %s was lost", job.job_id)
            self.api.heartbeat(self.settings.worker_id, self.settings.provider)
        except Exception as e:
            log.warning("heartbeat failed: %s", e, exc_info=True)

    def team_started(self, job: Job) -> bool:
        """Opt-in (DESK_AUTONOMOUS_TEAM=enabled): a paper full-team fixture run is researched by
        the autonomous team. False leaves the job to the fixed graph, as before."""
        if job.kind not in ("run.start", "run.review", "run.answer", "run.watch"):
            return False
        saver = getattr(self.graph, "checkpointer", None)
        if job.kind == "run.answer" and (saver is None or isinstance(saver, bool)):
            return True  # no team thread can exist: a no-op, never an unknown kind
        if saver is None or isinstance(saver, bool):
            return False
        if job.kind == "run.answer":
            # team path only: with no team thread this is a no-op, never an unknown kind
            team.answer_run(
                self.api,
                self.gateway,
                self.settings,
                saver,
                job.tenant_id,
                job.run_id,
                job.lease_epoch,
                job.payload,
            )
            return True
        if job.kind == "run.watch":
            # a run the team researched has a team thread, whatever the flag says now
            return team.watch_run(
                self.api,
                self.gateway,
                self.settings,
                saver,
                job.tenant_id,
                job.run_id,
                job.lease_epoch,
            )
        if job.kind == "run.review":
            # a run the team researched has a team thread, whatever the flag says now
            return team.review_run(
                self.api,
                self.gateway,
                self.settings,
                saver,
                job.tenant_id,
                job.run_id,
                job.lease_epoch,
            )
        if not team.enabled():
            return False
        config: RunnableConfig = {"configurable": {"thread_id": str(job.run_id)}}
        fixed = self.graph.get_state(config)
        if fixed.values or fixed.next:
            return False  # the fixed graph already started this run
        return team.start_run(
            self.api,
            self.gateway,
            self.settings,
            saver,
            job.tenant_id,
            job.run_id,
            job.lease_epoch,
        )

    def position_agent(self, job: Job) -> bool:
        """`run.watch` on a paper Market run: the position agent (P1) reads the frame and may send
        one exit intent by policy id. False leaves every other job to the graph, as before. With a
        real model profile the position monitor's model call chooses (`choice_from_monitor`);
        the fixture provider stays deterministic (`fixture_choice`, which holds unless the
        `DESK_POSITION_AGENT_DRILL` fixture drill names a policy)."""
        if job.kind != "run.watch":
            return False
        ctx = self.api.get_run_context(job.tenant_id, job.run_id)
        if not ctx.is_market or ctx.environment != "paper":
            return False
        profile = next((p for p in ctx.profiles if p.role == "position_monitor"), None)
        if self.settings.provider == "fixture" or profile is None or uses_fixture(profile):
            # no model call: the monitor's lane still says why (the desk keeps the first reason)
            code = "profile_revoked" if profile is None else "fixture_provider"
            Nodes(self.api, self.gateway).no_model_call(ctx, "position_monitor", code)
            choose: Chooser = position_agent.fixture_choice
        else:
            choose = self.monitor_choice(ctx, job)
        position_agent.manage(self.api, job.tenant_id, job.run_id, choose)
        return True

    def monitor_choice(self, ctx: RunContext, job: Job) -> Chooser:
        """The position monitor's model call on the frame. The gateway reserves the worst case
        under the desk's caps (run, mandate day, the $5.00 Market day) before calling; a refused
        reservation or a failed call holds, and the lane records why. Rust validates the policy id.
        shortcut: one call per run (logical invocation `watch`, round 1); a later wake reuses the
        stored answer. Upgrade to a round per position generation if the agent should re-decide."""
        nodes = Nodes(self.api, self.gateway)
        config: RunnableConfig = {
            "configurable": {"thread_id": str(job.run_id), "lease_epoch": job.lease_epoch}
        }

        def choose(frame: dict[str, Any]) -> ExitChoice | None:
            try:
                output, meta = nodes.call(
                    ctx, "position_monitor", config, tool_facts={"position_frame": frame}
                )
                nodes.append(ctx, output, meta, config, {})
            except Abstain as e:
                nodes.market_refusal(ctx, "position_monitor", e)
                return None
            if not isinstance(output.output, MonitorOutput):
                return None
            return position_agent.choice_from_monitor(output.output)

        return choose

    def run_once(self) -> bool:
        """Process at most one job. False when none was available."""
        job = self.queue.lease_next()
        if job is None:
            return False
        self.current = job
        try:
            if job.kind == "model.check":
                run_check(self.api, self.gateway, self.queue, job)
                self.queue.complete(job)
            elif self.team_started(job) or self.position_agent(job):
                self.queue.complete(job)
            elif execute_job(self.graph, job) == "defer":
                self.queue.fail(job, "waiting for an earlier step of the run", 5.0)
            else:
                self.queue.complete(job)
        except BadJob as e:
            log.error("job %s failed: %s", job.job_id, e)
            self.queue.fail(job, str(e), None)
        except Exception as e:
            log.exception("job %s (%s) failed", job.job_id, job.kind)
            self.queue.fail(job, f"{type(e).__name__}: {e}", float(2**job.lease_epoch))
        finally:
            self.current = None
        return True


def provider_mode(name: str) -> Literal["fixture", "profile"]:
    """`live` is an alias of `profile`: each role profile picks its own adapter."""
    return "fixture" if name == "fixture" else "profile"


def parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="research-worker")
    p.add_argument("--provider", choices=["fixture", "profile", "live"], required=True)
    p.add_argument("--once", action="store_true", help="process at most one job, then exit")
    return p


def main(argv: list[str] | None = None) -> int:
    args = parser().parse_args(argv)
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s %(message)s")
    # request URLs add nothing to the job log
    logging.getLogger("httpx").setLevel(logging.WARNING)
    settings = replace(load_settings(), provider=provider_mode(args.provider))
    api = InternalApi(settings.api_url, settings.service_token)
    stop = threading.Event()
    if threading.current_thread() is threading.main_thread():
        for signum in (signal.SIGTERM, signal.SIGINT):
            signal.signal(signum, lambda *_: stop.set())
    try:
        with (
            ConnectionPool(settings.db_dsn, min_size=1, max_size=3) as pool,
            open_checkpointer(settings.db_dsn) as saver,
        ):
            gateway = Gateway(api, settings)
            queue = JobQueue(pool, settings.worker_id, settings.lease_s)
            graph = compiled(saver, api=api, gateway=gateway)
            worker = Worker(settings, api, queue, graph, gateway)
            finished = threading.Event()

            def heartbeat() -> None:
                while not finished.wait(HEARTBEAT_S):
                    worker.beat()

            worker.beat()
            thread = threading.Thread(target=heartbeat, name="heartbeat", daemon=True)
            thread.start()
            try:
                while not stop.is_set():
                    worker.reconcile_if_due()
                    try:
                        worked = worker.run_once()
                    except Exception:
                        if args.once:
                            raise
                        log.exception("job queue unavailable")
                        worked = False
                    if args.once:
                        break
                    if not worked:
                        stop.wait(settings.poll_interval_s)
            finally:
                finished.set()
                thread.join(timeout=HEARTBEAT_S)
    finally:
        api.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
