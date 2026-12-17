import type { RunState, RunSummary, Scope } from "@/lib/ipc/types";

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
  queued: { label: "Queued", tone: "neutral" },
  running: { label: "Running", tone: "info" },
  awaiting_verification: { label: "Awaiting verification", tone: "warning" },
  paused: { label: "Paused", tone: "warning" },
  interrupted: { label: "Interrupted", tone: "warning" },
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
