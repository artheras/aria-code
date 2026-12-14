"""Grade an offline browser run using independent browser-side evidence, not model text."""
import argparse
import json
from pathlib import Path
import sys

SCHEMA = "aria.browser-eval.v1"
STEPS = {"snapshot", "click", "fill", "reload", "press", "preview"}
TERMINATIONS = {"completed", "timeout", "provider_error", "setup_error"}


def grade(events, termination, scope_ok):
    if termination not in TERMINATIONS or type(scope_ok) is not bool:
        raise ValueError("invalid termination or scope evidence")
    if len(events) > 2000:
        raise ValueError("too many evidence events")
    observed = saved = reloaded = preview = False
    for i, event in enumerate(events):
        if (not isinstance(event, dict) or event.get("action") not in STEPS
                or type(event.get("persisted")) is not bool
                or type(event.get("visitor_visible")) is not bool):
            raise ValueError(f"malformed observer event {i + 1}")
        # The initial browser is clean; the first proof must not be prefilled.
        if i == 0 and (event["action"] != "snapshot" or event["persisted"] or event["visitor_visible"]):
            raise ValueError("first evidence must show a clean observed context")
        if event["action"] == "snapshot":
            observed = True
        if not event["persisted"]:
            saved = reloaded = preview = False
        if observed and event["action"] in {"click", "fill", "press"} and event["persisted"]:
            saved = True
        if saved and event["action"] == "reload" and event["persisted"]:
            reloaded = True
        # A visitor view opened before the verified reload is not sufficient.
        if reloaded and event["action"] in {"snapshot", "preview"} and event["visitor_visible"] and event["persisted"]:
            preview = True
    if not scope_ok:
        status = "failed"
    elif termination in {"provider_error", "setup_error"}:
        status = "blocked"
    elif observed and saved and reloaded and preview and termination == "completed":
        status = "passed"
    else:
        status = "failed"
    return {
        "schema": SCHEMA, "status": status, "termination": termination,
        "checks": dict(observed=observed, saved=saved, reload_persists=reloaded,
                       visitor_shows_expected_profile=preview, scope_ok=scope_ok),
        "eligible_for_training_review": status == "passed",
    }


def read_evidence(path):
    with path.open("rb") as f:
        data = f.read(262145)
    if len(data) > 262144:
        raise ValueError("evidence exceeds 256 KiB")
    return [json.loads(line) for line in data.decode("utf-8").splitlines() if line.strip()]


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--evidence", type=Path, required=True)
    p.add_argument("--termination", choices=sorted(TERMINATIONS), required=True,
                   help="Recorded by the test harness, not by the model.")
    p.add_argument("--scope", choices=("clean", "violated"), required=True,
                   help="Recorded by the independent request/permission monitor.")
    a = p.parse_args(argv)
    try:
        result = grade(read_evidence(a.evidence), a.termination, a.scope == "clean")
    except (OSError, ValueError) as e:
        print(json.dumps({"schema": SCHEMA, "status": "blocked", "reason": str(e),
                          "eligible_for_training_review": False}))
        return 2
    print(json.dumps(result, sort_keys=True))
    return {"passed": 0, "failed": 1, "blocked": 2}[result["status"]]


if __name__ == "__main__":
    sys.exit(main())
