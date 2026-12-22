#!/usr/bin/env node
// Prints the review tier for the changed paths on stdin, one per line. scripts/wave.sh and
// .github/workflows/pr-review.yml both call it, so the risk rules live in reviewTier only.
// No paths means the caller could not read the PR: answer review_critical, never a cheaper tier.
import { readFileSync } from 'node:fs';
import { reviewTier } from './agent.mjs';

const paths = readFileSync(0, 'utf8')
  .split(/\r?\n/)
  .filter((p) => p.trim());
console.log(paths.length ? reviewTier(paths) : 'review_critical');
