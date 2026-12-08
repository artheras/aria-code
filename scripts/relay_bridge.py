#!/usr/bin/env python3
"""Lightweight local relay bridge for aria-code <-> Arthera iOS/API.

Reports this workstation's heartbeat (hostname, platform, workspace names) to
`POST /api/v2/code/devices/heartbeat` and polls `GET /api/v2/code/tasks` for
tasks dispatched from Aria iOS.
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import shlex
import socket
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple


def _request(
    base_url: str,
    path: str,
    *,
    method: str = "GET",
    token: Optional[str] = None,
    user_id: Optional[str] = None,
    body: Optional[Dict[str, Any]] = None,
) -> Dict[str, Any]:
    url = base_url.rstrip("/") + path
    headers = {"Accept": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if user_id:
        headers["X-User-Id"] = user_id
    data = None
    if body is not None:
        headers["Content-Type"] = "application/json"
        data = json.dumps(body).encode("utf-8")
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=15) as resp:
        return json.loads(resp.read().decode("utf-8"))


def send_heartbeat(
    base_url: str,
    *,
    device_id: str,
    hostname: str,
    workspaces: List[str],
    token: Optional[str],
    user_id: Optional[str],
) -> None:
    _request(
        base_url,
        "/api/v2/code/devices/heartbeat",
        method="POST",
        token=token,
        user_id=user_id,
        body={
            "device_id": device_id,
            "hostname": hostname,
            "platform": platform.system(),
            "workspace_names": workspaces,
            "active_tasks": 0,
        },
    )


def fetch_queued_tasks(
    base_url: str,
    *,
    device_id: str,
    token: Optional[str],
    user_id: Optional[str],
) -> List[Dict[str, Any]]:
    res = _request(
        base_url,
        f"/api/v2/code/tasks?device_id={device_id}",
        token=token,
        user_id=user_id,
    )
    tasks = ((res.get("data") or {}).get("tasks")) or []
    return [t for t in tasks if isinstance(t, dict) and t.get("status") == "queued"]


def update_task_status(
    base_url: str,
    *,
    task_id: str,
    status: str,
    summary: Optional[str] = None,
    token: Optional[str],
    user_id: Optional[str],
) -> None:
    payload: Dict[str, Any] = {"status": status}
    if summary is not None:
        payload["summary"] = summary
    _request(
        base_url,
        f"/api/v2/code/tasks/{task_id}",
        method="PATCH",
        token=token,
        user_id=user_id,
        body=payload,
    )


def execute_local_task(
    prompt: str,
    *,
    exec_bin: str = "aria",
    workspace_dir: Optional[str] = None,
    timeout_seconds: int = 300,
) -> Tuple[str, str]:
    """Run a queued task via the local aria CLI and return (status, summary)."""
    cmd = [*shlex.split(exec_bin), prompt]
    cwd = workspace_dir if workspace_dir and Path(workspace_dir).is_dir() else None
    try:
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=timeout_seconds,
            check=False,
        )
        output = (proc.stdout or proc.stderr or "").strip()
        summary = output[-900:] if output else f"Exited with code {proc.returncode}"
        return ("completed" if proc.returncode == 0 else "failed", summary)
    except subprocess.TimeoutExpired:
        return ("failed", f"Task timed out after {timeout_seconds}s")
    except OSError as exc:
        return ("failed", f"Failed to launch {exec_bin}: {exc}")


def main() -> None:
    parser = argparse.ArgumentParser(description="aria-code local relay bridge")
    parser.add_argument("--api", default=os.getenv("ARTHERA_API_URL", "http://127.0.0.1:8000"))
    parser.add_argument("--user-id", default=os.getenv("ARTHERA_USER_ID"))
    parser.add_argument("--token", default=os.getenv("ARTHERA_TOKEN"))
    parser.add_argument("--workspace", action="append", default=[])
    parser.add_argument("--workspace-dir", default=os.getcwd())
    parser.add_argument("--exec-bin", default=os.getenv("ARIA_EXEC_BIN", "aria"))
    parser.add_argument("--execute", action="store_true", help="Execute queued tasks locally and report status back")
    parser.add_argument("--interval", type=int, default=20)
    parser.add_argument("--once", action="store_true")
    args = parser.parse_args()

    hostname = socket.gethostname()
    device_id = f"{hostname}-{os.getuid() if hasattr(os, 'getuid') else 'local'}"
    workspaces = args.workspace or [Path(args.workspace_dir).name]

    while True:
        try:
            send_heartbeat(
                args.api,
                device_id=device_id,
                hostname=hostname,
                workspaces=workspaces,
                token=args.token,
                user_id=args.user_id,
            )
            queued = fetch_queued_tasks(
                args.api,
                device_id=device_id,
                token=args.token,
                user_id=args.user_id,
            )
            for task in queued:
                task_id = str(task.get("id") or "")
                prompt = str(task.get("prompt") or "")
                print(f"[relay] queued task {task_id}: {prompt}")
                if args.execute and task_id and prompt:
                    update_task_status(
                        args.api,
                        task_id=task_id,
                        status="running",
                        token=args.token,
                        user_id=args.user_id,
                    )
                    final_status, summary = execute_local_task(
                        prompt,
                        exec_bin=args.exec_bin,
                        workspace_dir=args.workspace_dir,
                    )
                    update_task_status(
                        args.api,
                        task_id=task_id,
                        status=final_status,
                        summary=summary,
                        token=args.token,
                        user_id=args.user_id,
                    )
        except urllib.error.URLError as exc:
            print(f"[relay] connection error: {exc}")
        if args.once:
            break
        time.sleep(max(5, args.interval))


if __name__ == "__main__":
    main()
