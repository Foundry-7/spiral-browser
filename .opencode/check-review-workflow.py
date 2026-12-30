#!/usr/bin/env python3
"""Static proof that the review model's environment has no OpenRouter key.

M3-23: the review-key-proxy step holds OPENROUTER_API_KEY and hands
opencode only a loopback base URL, an allowlisted model set and a
throwaway run token. This check fails on the workflow file when any
step that invokes opencode names the key in its environment.
"""

import sys
from pathlib import Path

import yaml

SECRET_REF = "${{ secrets.OPENROUTER_API_KEY }}"


def find_step(steps, step_id):
    for index, step in enumerate(steps):
        if isinstance(step, dict) and step.get("id") == step_id:
            return index, step
    return None, None


def main():
    path = Path(sys.argv[1] if len(sys.argv) > 1 else ".github/workflows/pr-review.yml")
    workflow = yaml.safe_load(path.read_text(encoding="utf-8"))
    errors = []

    if "OPENROUTER_API_KEY" in (workflow.get("env") or {}):
        errors.append("workflow-level env names OPENROUTER_API_KEY")
    review_job = (workflow.get("jobs") or {}).get("review") or {}
    if "OPENROUTER_API_KEY" in (review_job.get("env") or {}):
        errors.append("review job env names OPENROUTER_API_KEY")
    steps = review_job.get("steps") or []
    proxy_index, proxy = find_step(steps, "review-key-proxy")
    review_index, review = find_step(steps, "review-run")

    if proxy is None:
        errors.append("missing review-key-proxy step")
    else:
        proxy_env = proxy.get("env") or {}
        if proxy_env.get("OPENROUTER_API_KEY") != SECRET_REF:
            errors.append("review-key-proxy step must hold ${{ secrets.OPENROUTER_API_KEY }}")
        if "REVIEW_MODEL" not in proxy_env:
            errors.append("review-key-proxy step must receive REVIEW_MODEL for the allowlist")
        if "REVIEW_FALLBACK_MODEL" not in proxy_env:
            errors.append("review-key-proxy step must receive REVIEW_FALLBACK_MODEL for the allowlist")

    if review is None:
        errors.append("missing review-run step")
    else:
        review_env = review.get("env") or {}
        if "OPENROUTER_API_KEY" in review_env:
            errors.append("review-run step env names OPENROUTER_API_KEY")
        for key, value in review_env.items():
            if "secrets.OPENROUTER_API_KEY" in str(value):
                errors.append(f"review-run step env {key} references the OpenRouter secret")
        run = str(review.get("run") or "")
        for needle in (
            'if [ -n "${OPENROUTER_API_KEY:-}" ]',
            "REVIEW_PROXY_TOKEN",
            "OPENCODE_CONFIG_CONTENT",
            "opencode run",
        ):
            if needle not in run:
                errors.append(f"review-run step is missing required guard or proxy wiring: {needle}")
    if proxy_index is not None and review_index is not None and proxy_index > review_index:
        errors.append("review-key-proxy must start before review-run")

    for step in steps:
        if not isinstance(step, dict):
            continue
        run = str(step.get("run") or "")
        if "opencode run" not in run:
            continue
        step_env = step.get("env") or {}
        label = step.get("id") or step.get("name") or "unnamed step"
        if "OPENROUTER_API_KEY" in step_env:
            errors.append(f"step {label} invokes opencode with OPENROUTER_API_KEY in its env")
        if "secrets.OPENROUTER_API_KEY" in str(step_env):
            errors.append(f"step {label} invokes opencode with the OpenRouter secret in its env")

    if errors:
        for error in errors:
            print(f"check-review-workflow: {error}", file=sys.stderr)
        return 1
    print("check-review-workflow: OK (opencode step environment names no OpenRouter key)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
