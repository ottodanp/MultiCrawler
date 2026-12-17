# MultiCrawler Documentation Index

Use this directory as the persistent source of truth. Do not rely on chat history or prior agent sessions.

| Document | Purpose |
|---|---|
| [AI Software Development Constitution](project/ai-software-development-constitution.md) | Binding development, testing, security, documentation, and review rules for the orchestrator and every subagent. |
| [Current Project State — Read This First](project/current-state.md) | Always-current handoff snapshot: active agents, latest commits, blocked work, known build/testability status, and immediate next steps. Update after every agent return/gate/decision. |
| [Handover Message for the New Manager Agent](project/handover-for-new-manager.md) | Copy/paste brief for the fresh lead orchestrator: required reading, exact recovery queue, worktree state, commands, and risks. |
| [Orchestration Handbook](project/orchestration-handbook.md) | How to run the project: worktrees, delegation, review/challenge standard, integration gates, recovery, live-site testing, and contract changes. |
| [Roadmap and Status](project/roadmap.md) | Current stage status, completed work, active/blocked tasks, and next steps. |
| [Decision Log](project/decisions.md) | Important architectural and process decisions with rationale. |
| [Known Issues, Risks, and Technical Debt](project/known-issues.md) | Open defects, accepted limitations, risks, assumptions, and planned gaps. |
| [Review Records](project/reviews/2026-12-17-senior-review-partial.md) | Independent review outputs/partials, including the interrupted senior cross-branch review leads. |
| [Test Results by Stage](test-results/README.md) | Verification evidence, executed commands/results, live-smoke records, and gate status for each stage (`stage-0.md` … `stage-5.md`). |
| [Stage Contracts](architecture/stage-contracts.md) | Normative cross-branch interface: DTOs, commands, events, run lifecycle, output layout, `Crawler Crate API (v1)`. |
| [Crawler Plan](plans/2026-12-16-2221-feat-crawler-engine-plan.md) | Crawler branch development plan (Stages 0–5, units U1–U12). |
| [Client Plan](plans/2026-12-16-2221-feat-client-orchestration-plan.md) | Client/Tauri branch development plan (Stages 0–5, units U1–U8). |
| [Frontend Plan](plans/2026-12-16-2221-feat-frontend-desktop-ui-plan.md) | Frontend branch development plan (Stages 0–5, units U1–U9). |

Authority order for implementation decisions: user instructions in the active session → development constitution → stage contract (cross-branch interfaces and DTOs) → branch plan (branch-specific KTDs and units) → roadmap/decisions/known-issues (status and prior choices). Update the owning document when a decision changes; never leave two conflicting sources of truth.
