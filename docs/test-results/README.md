# Test Results by Stage

This directory records verification evidence for every stage. It is part of the persistent project knowledge required by the [development constitution](../project/ai-software-development-constitution.md) and [orchestration handbook](../project/orchestration-handbook.md).

## Files

| File | Status |
|---|---|
| [stage-0.md](stage-0.md) | Completed — gate passed |
| [stage-1.md](stage-1.md) | Completed — automated + engine live smoke passed; full clicked-UI E2E gap recorded |
| [stage-2.md](stage-2.md) | Completed — gate passed with recorded gaps (clicked-UI E2E/live UI smoke, Stage 4 follow-ups) |
| [stage-3.md](stage-3.md) | Completed — gate passed with recorded gaps (clicked-UI E2E/live UI smoke, Stage 4/5 carryovers) |
| [stage-4.md](stage-4.md) | Completed — gate passed with recorded gaps (clicked-UI/live verification, Edge real tests, KI-21/22 residuals) |
| [stage-5.md](stage-5.md) | Completed — gate passed with recorded gaps (clicked-UI/WebView2 console/clean-VM offline/signing/manual accessibility) |
| [TEMPLATE.md](TEMPLATE.md) | Template for updating a stage record |

## Recording Rules

1. Update `stage-N.md` whenever a branch submission is verified on `main`, a review finding changes the result, or a stage gate or live-site smoke is run.
2. Record only commands that were actually executed and their real outcomes. Distinguish agent-reported checks from orchestrator re-runs on `main`.
3. Record what was **not** verified, known limitations, open findings, and live-smoke scope (URL, limits, robots setting, output directory, observations).
4. Never paste secrets, cookie values, or private tokens into test records.
5. Stage gate status values: `Not started`, `In progress`, `Blocked`, `Passed`, `Passed with recorded gaps`.
6. Keep entries concise and dated; link commits, commits' branch, and related issues in `docs/project/known-issues.md`.
