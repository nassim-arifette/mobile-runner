"""Run the same device-free checks locally and before native CI builds."""

from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]


def main() -> int:
    # Catch simple errors before compiling the application or starting a guest.
    for command in (
        ["cargo", "fmt", "--all", "--", "--check"],
        [sys.executable, "-B", "-m", "unittest", "discover", "-s", "tests", "-p", "test_*.py"],
        ["node", "--test", "tests/studio.mjs"],
        ["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"],
        # Forking tests must not inherit another test's open listener.
        ["cargo", "test", "--locked", "--", "--test-threads=1"],
    ):
        print("+", *command, flush=True)
        try:
            result = subprocess.run(command, cwd=ROOT)
        except FileNotFoundError:
            print(f"Missing executable on PATH: {command[0]}", file=sys.stderr)
            return 1
        if result.returncode:
            return result.returncode
    return 0


if __name__ == "__main__":
    sys.exit(main())
