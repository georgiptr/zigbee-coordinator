"""Run with uv run python scripts/check.py. No hardware access."""

import subprocess
import sys
from pathlib import Path

from coverage import Coverage

ROOT = Path(__file__).resolve().parent.parent
ADAPTERS = {"__init__.py", "cli.py", "io.py", "simulator.py"}


def main():
    for args in (
        ["ruff", "format", "--check", "."],
        ["ruff", "check", "."],
        ["coverage", "run", "-m", "unittest", "discover", "-s", "tests"],
        ["coverage", "report"],
    ):
        subprocess.run([sys.executable, "-m", *args], cwd=ROOT, check=True)
    coverage = Coverage(config_file=str(ROOT / "pyproject.toml"), data_file=str(ROOT / ".coverage"))
    coverage.load()
    statements = missing = 0
    # New modules are core unless explicitly named as a thin adapter.
    for path in sorted((ROOT / "zigbee_tools").rglob("*.py")):
        if path.name in ADAPTERS:
            continue
        _, executable, _, uncovered, _ = coverage.analysis2(str(path))
        statements += len(executable)
        missing += len(uncovered)
    measured = 100 * (statements - missing) / statements if statements else 0
    print(
        f"Production core line coverage: {measured:.2f}% ({statements - missing}/{statements}); gate 95%"
    )
    if measured < 95:
        raise SystemExit("Core coverage gate failed")


if __name__ == "__main__":
    main()
