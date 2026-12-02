"""Cross-language check: every successful `/internal/v1` response recorded from the real server
must parse with the research worker's models. Runs in the worker's virtualenv.

Usage: python internal_models.py <directory of *.jsonl records>
"""

import json
import re
import sys
from pathlib import Path

from pydantic import BaseModel, ValidationError

from research_worker.market_news import MarketNews
from research_worker.models import (
    EvidenceItem,
    FeatureSet,
    ModelCheckJobDetail,
    NodeResult,
    PendingUsageAttempt,
    ProposalOutcome,
    ProviderCredential,
    Ranking,
    RunContext,
    SettledAttempt,
    SizingResult,
)

# path pattern -> (model, key of the list of models or None)
TYPED: dict[str, tuple[type[BaseModel], str | None]] = {
    r"/runs/[^/]+/context": (RunContext, None),
    r"/snapshots/[^/]+/evidence": (EvidenceItem, "items"),
    r"/snapshots/[^/]+/features": (FeatureSet, None),
    r"/runs/[^/]+/score": (Ranking, None),
    r"/runs/[^/]+/size-preview": (SizingResult, None),
    r"/runs/[^/]+/proposals": (ProposalOutcome, None),
    r"/runs/[^/]+/node-results/[^/]+": (NodeResult, None),
    r"/providers/[^/]+/credential": (ProviderCredential, None),
    r"/usage/attempts\?pending": (PendingUsageAttempt, "items"),
    r"/usage/attempts/[^/]+/reconcile": (SettledAttempt, None),
    r"/model-checks/[^/]+": (ModelCheckJobDetail, None),
    r"/market/news": (MarketNews, None),
}
# responses the client reads as plain objects: exactly these members
PLAIN: dict[str, set[str]] = {
    r"/scenarios/evaluate": {"scenario_id", "stress_loss", "within_limit", "stress_limit"},
    r"/runs/[^/]+/events": {"seq", "event_id", "replayed"},
    r"/usage/reservations": {"reservation_id", "state"},
    r"/usage/attempts": {"attempt_id"},
    r"/usage/attempts/[^/]+/settle": {"attempt_id", "finality", "cost"},
    r"/runs/[^/]+/abstain": {"run_status"},
    r"/runs/[^/]+/review": {"revision", "status"},
    r"/heartbeat": set(),
    r"/model-checks/[^/]+/result": {"check_id", "status"},
    r"/runs/[^/]+/exit": {"queued", "quantity"},
}


def main(directory: str) -> int:
    seen: dict[str, int] = {}
    failures: set[str] = set()
    for file in sorted(Path(directory).glob("*.jsonl")):
        for line in file.read_text("utf-8").splitlines():
            record = json.loads(line)
            path = record["path"].split("?")[0]
            if not path.startswith("/internal/v1/") or not 200 <= record["status"] < 300:
                continue
            path = path.removeprefix("/internal/v1")
            if path == "/usage/attempts" and record["method"] == "GET":
                path += "?pending"  # the list shares its path with startUsageAttempt
            body = record["body"]
            for pattern, (model, items) in TYPED.items():
                if re.fullmatch(pattern, path):
                    seen[pattern] = seen.get(pattern, 0) + 1
                    try:
                        for value in body[items] if items else [body]:
                            model.model_validate(value)
                    except ValidationError as error:
                        failures.add(f"{model.__name__} from {pattern}: {error.errors()[:3]}")
                    break
            else:
                for pattern, members in PLAIN.items():
                    if re.fullmatch(pattern, path):
                        seen[pattern] = seen.get(pattern, 0) + 1
                        if set(body or {}) != members:
                            failures.add(f"{pattern}: members {sorted(body or {})}")
                        break
                else:
                    failures.add(f"no model for {path}")
    for pattern in [*TYPED, *PLAIN]:
        if pattern not in seen:
            failures.add(f"no recorded response for {pattern}")
    print(f"internal responses parsed by the worker models: {sum(seen.values())} across {len(seen)} routes")
    for failure in sorted(failures):
        print(f"FAIL {failure}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
