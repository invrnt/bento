from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path


def _pytest_workers() -> int:
    raw = os.environ.get("BENTO_PYTEST_WORKERS")
    if raw is not None:
        return max(0, int(raw))
    cpus = os.cpu_count() or 2
    return min(8, max(2, cpus // 2))


def main() -> int:
    repo_root = Path(__file__).resolve().parents[2]
    cmd = ["uv", "run", "pytest"]
    workers = _pytest_workers()
    if workers > 0:
        cmd.extend(["-n", str(workers), "--dist", "worksteal"])
    return subprocess.run(cmd, cwd=repo_root / "apps" / "api", check=False).returncode


if __name__ == "__main__":
    sys.exit(main())
