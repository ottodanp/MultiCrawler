import type { MultiCrawlerApi } from "@/lib/ipc/api";
import { describeError } from "@/lib/ipc/api";
import type {
  ListRunsQuery,
  RunState,
  RunSummary,
} from "@/lib/ipc/types";

/**
 * Shared active-run query helpers used by the app store bootstrap/resubscribe
 * path and the Active runs view. Keeping one paginated fetch implementation
 * guarantees the same cursor/cap/error/dedupe semantics everywhere.
 */

export type ActiveRunState =
  | "running"
  | "awaiting_verification"
  | "queued"
  | "paused"
  | "interrupted";

export const ACTIVE_RUN_STATES: readonly ActiveRunState[] = [
  "running",
  "awaiting_verification",
  "queued",
  "paused",
  "interrupted",
];

export const ACTIVE_RUN_STATE_LABELS: Record<ActiveRunState, string> = {
  running: "Running",
  awaiting_verification: "Awaiting verification",
  queued: "Queued",
  paused: "Paused",
  interrupted: "Interrupted",
};

export const ACTIVE_RUN_PAGE_LIMIT = 200;
export const MAX_ACTIVE_RUN_PAGES = 100;

export interface ActiveRunsSnapshot {
  runs: RunSummary[];
  errors: string[];
  complete: boolean;
}

export function isActiveRunState(state: RunState): state is ActiveRunState {
  return (
    state === "running" ||
    state === "awaiting_verification" ||
    state === "queued" ||
    state === "paused" ||
    state === "interrupted"
  );
}

async function fetchActiveRunsForState(
  api: MultiCrawlerApi,
  state: ActiveRunState,
): Promise<RunSummary[]> {
  const runs: RunSummary[] = [];
  const seenCursors = new Set<string>();
  let cursor: string | undefined;
  for (let pageCount = 0; ; pageCount += 1) {
    if (pageCount >= MAX_ACTIVE_RUN_PAGES) {
      throw new Error(
        `Active run pagination exceeded ${MAX_ACTIVE_RUN_PAGES} pages for ${ACTIVE_RUN_STATE_LABELS[state]}.`,
      );
    }
    const query: ListRunsQuery = { state, limit: ACTIVE_RUN_PAGE_LIMIT };
    if (cursor !== undefined) {
      query.cursor = cursor;
    }
    const page = await api.listRuns(query);
    runs.push(...page.items);
    if (page.next_cursor === null) {
      break;
    }
    if (page.next_cursor === cursor || seenCursors.has(page.next_cursor)) {
      throw new Error(
        `Active run pagination returned a repeated cursor for ${ACTIVE_RUN_STATE_LABELS[state]}.`,
      );
    }
    seenCursors.add(page.next_cursor);
    cursor = page.next_cursor;
  }
  return runs;
}

export async function fetchActiveRunsSnapshot(
  api: MultiCrawlerApi,
): Promise<ActiveRunsSnapshot> {
  const results = await Promise.all(
    ACTIVE_RUN_STATES.map(async (runState) => {
      try {
        const runs = await fetchActiveRunsForState(api, runState);
        return { state: runState, runs, error: null as string | null };
      } catch (caught: unknown) {
        return {
          state: runState,
          runs: [] as RunSummary[],
          error: describeError(caught),
        };
      }
    }),
  );

  const errors: string[] = [];
  const deduped = new Map<string, RunSummary>();
  for (const result of results) {
    if (result.error) {
      errors.push(
        `${ACTIVE_RUN_STATE_LABELS[result.state]}: ${result.error}`,
      );
    }
    for (const run of result.runs) {
      if (!isActiveRunState(run.state)) {
        continue;
      }
      // Later per-state results win for duplicate run_id entries; callers
      // still get one deduped summary.
      deduped.set(run.run_id, run);
    }
  }

  return {
    runs: [...deduped.values()],
    errors,
    complete: errors.length === 0,
  };
}
