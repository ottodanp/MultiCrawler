import type { RunState, RunSummary, Scope } from "@/lib/ipc/types";
import { ACTIVE_RUN_STATE_LABELS } from "@/lib/store/active-runs";

export function scopeLabel(scope: Scope): string {
  switch (scope) {
    case "registrable_domain":
      return "Registrable domain and all subdomains";
    case "host_exact":
      return "Exact host only";
  }
}

export const RUN_STATE_META: Record<
  RunState,
  {
    label: string;
    tone: "neutral" | "info" | "warning" | "success" | "danger";
  }
> = {
  queued: { label: ACTIVE_RUN_STATE_LABELS.queued, tone: "neutral" },
  running: { label: ACTIVE_RUN_STATE_LABELS.running, tone: "info" },
  awaiting_verification: {
    label: ACTIVE_RUN_STATE_LABELS.awaiting_verification,
    tone: "warning",
  },
  paused: { label: ACTIVE_RUN_STATE_LABELS.paused, tone: "warning" },
  interrupted: { label: ACTIVE_RUN_STATE_LABELS.interrupted, tone: "warning" },
  cancelled: { label: "Cancelled", tone: "neutral" },
  completed: { label: "Completed", tone: "success" },
  completed_with_errors: { label: "Completed with errors", tone: "warning" },
  failed: { label: "Failed", tone: "danger" },
};

export function pauseReasonLabel(run: RunSummary): string | null {
  if (run.state !== "paused" || !run.pause_reason) {
    return null;
  }
  switch (run.pause_reason) {
    case "user":
      return "Paused by you";
    case "app_close":
      return "Paused when app closed";
    case "storage_error":
      return "Paused: storage error";
  }
}

export function pauseReasonDescription(run: RunSummary): string | null {
  if (run.state !== "paused" || !run.pause_reason) {
    return null;
  }
  switch (run.pause_reason) {
    case "user":
      return "The run was paused by you. Choose Resume to continue crawling.";
    case "app_close":
      return "The app closed while this run was active. Choose Resume to continue crawling.";
    case "storage_error": {
      const failure = run.error_summary?.trim()
        ? run.error_summary.trim()
        : "A storage write failed.";
      return `${failure} Failing path: ${run.output_dir}. Fix the storage path before resuming.`;
    }
  }
}
