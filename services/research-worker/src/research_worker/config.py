"""Owner: task E. Settings from the environment."""

import os
import socket
from dataclasses import dataclass, field
from pathlib import Path
from typing import Literal

from psycopg.conninfo import conninfo_to_dict, make_conninfo

DEFAULT_PASSWORD_FILE = "/run/secrets/db_research"


@dataclass(frozen=True)
class Settings:
    api_url: str
    service_token: str = field(repr=False)
    db_dsn: str = field(repr=False)
    # "live" is accepted as an alias of "profile"
    provider: Literal["fixture", "profile", "live"]
    worker_id: str
    fixtures_dir: Path
    poll_interval_s: float = 0.5
    lease_s: int = 30


def _required(name: str) -> str:
    value = os.environ.get(name)
    if not value:
        raise RuntimeError(f"{name} must be set")
    return value


def _database_dsn() -> str:
    env = os.environ
    password_file = Path(env.get("DESK_DB_PASSWORD_FILE", DEFAULT_PASSWORD_FILE))
    password = password_file.read_text("utf-8").strip() if password_file.is_file() else None
    dsn = env.get("DESK_RESEARCH_DSN")
    if dsn:
        if password and "password" not in conninfo_to_dict(dsn):
            return make_conninfo(dsn, password=password)
        return dsn
    return make_conninfo(
        host=_required("DESK_DB_HOST"),
        port=env.get("DESK_DB_PORT", "5432"),
        dbname=env.get("DESK_DB_NAME", "desk"),
        user=env.get("DESK_DB_USER", "desk_research"),
        password=password,
    )


def load_settings() -> Settings:
    """DESK_API_URL, DESK_SERVICE_TOKEN_FILE, DESK_DB_* or DESK_RESEARCH_DSN
    (+ /run/secrets/db_research), DESK_FIXTURES_DIR. The CLI sets `provider`."""
    token = Path(_required("DESK_SERVICE_TOKEN_FILE")).read_text("utf-8").strip()
    if not token:
        raise RuntimeError("the service token file is empty")
    return Settings(
        api_url=_required("DESK_API_URL").rstrip("/"),
        service_token=token,
        db_dsn=_database_dsn(),
        provider="fixture",
        worker_id=os.environ.get("DESK_WORKER_ID")
        or f"research-{socket.gethostname()}-{os.getpid()}",
        fixtures_dir=Path(os.environ.get("DESK_FIXTURES_DIR", "/usr/share/desk/fixtures")),
    )
