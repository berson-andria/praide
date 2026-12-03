"""CLI for the Praide workflow mock (an approximation; behavior can differ)."""

import argparse
import json
from dataclasses import asdict

from .host import MockHost


def main():
    parser = argparse.ArgumentParser(
        description="Run a workflow against a mock approximation of the app host; behavior can differ from the real host."
    )
    parser.add_argument("script")
    parser.add_argument("--fixture", required=True)
    parser.add_argument("--uv", action="store_true")
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    result = MockHost(args.fixture).run(
        args.script, use_uv=args.uv, timeout=args.timeout
    )
    if args.json:
        print(json.dumps(asdict(result), ensure_ascii=False, indent=2))
    else:
        print(
            f"Mock host (approximation): {result.outcome}; exit={result.exit_code}; timed_out={result.timed_out}\n{result.summary or ''}{result.reason or ''}"
        )
    return 0 if result.outcome == "needs_review" else 1


if __name__ == "__main__":
    raise SystemExit(main())
