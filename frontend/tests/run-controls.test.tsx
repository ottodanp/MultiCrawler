import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { RunControls } from "@/features/runs/RunControls";
import {
  fixtureRunIds,
  fixtureRunSummary,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { RunState, RunSummary } from "@/lib/ipc/types";
import { useAppStore } from "@/lib/store/app-store";

function runWith(overrides: Partial<RunSummary>): RunSummary {
  return { ...structuredClone(fixtureRunSummary), ...overrides };
}

function StoreStateProbe({ runId }: { runId: string }) {
  const { state } = useAppStore();
  const run = state.runs.find((candidate) => candidate.run_id === runId);
  return (
    <span data-testid="store-run-state">{run?.state ?? "missing"}</span>
  );
}

describe("RunControls", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("shows Pause, Resume, and Cancel per lifecycle state with no controls for terminal runs", () => {
    const api = new MockApi();
    const view = render(
      <Providers api={api}>
        <RunControls run={fixtureRunSummary} />
      </Providers>,
    );

    const cases: Array<{
      state: RunState;
      pause: boolean;
      resume: boolean;
      cancel: boolean;
    }> = [
      { state: "running", pause: true, resume: false, cancel: true },
      { state: "awaiting_verification", pause: true, resume: false, cancel: true },
      { state: "paused", pause: false, resume: true, cancel: true },
      { state: "interrupted", pause: false, resume: true, cancel: true },
      { state: "queued", pause: false, resume: false, cancel: true },
      { state: "completed", pause: false, resume: false, cancel: false },
      { state: "completed_with_errors", pause: false, resume: false, cancel: false },
      { state: "failed", pause: false, resume: false, cancel: false },
      { state: "cancelled", pause: false, resume: false, cancel: false },
    ];

    for (const entry of cases) {
      view.rerender(
        <Providers api={api}>
          <RunControls
            run={runWith({
              state: entry.state,
              pause_reason: entry.state === "paused" ? "user" : null,
            })}
          />
        </Providers>,
      );
      expect(
        Boolean(screen.queryByRole("button", { name: "Pause" })),
        `${entry.state} Pause`,
      ).toBe(entry.pause);
      expect(
        Boolean(screen.queryByRole("button", { name: "Resume" })),
        `${entry.state} Resume`,
      ).toBe(entry.resume);
      expect(
        Boolean(screen.queryByRole("button", { name: "Cancel run" })),
        `${entry.state} Cancel`,
      ).toBe(entry.cancel);
    }
  });

  it("disables controls while pause is pending and updates the store from the returned summary", async () => {
    const api = new MockApi();
    let resolvePause!: (run: RunSummary) => void;
    vi.spyOn(api, "pauseRun").mockImplementationOnce(
      () =>
        new Promise<RunSummary>((resolve) => {
          resolvePause = resolve;
        }),
    );
    const onUpdated = vi.fn();
    render(
      <Providers api={api}>
        <RunControls run={fixtureRunSummary} onUpdated={onUpdated} />
        <StoreStateProbe runId={fixtureRunIds.primary} />
      </Providers>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("store-run-state").textContent).toBe("running");
    });
    fireEvent.click(screen.getByRole("button", { name: "Pause" }));
    await waitFor(() => {
      expect(
        (screen.getByRole("button", { name: "Pause" }) as HTMLButtonElement)
          .disabled,
      ).toBe(true);
      expect(
        (screen.getByRole("button", { name: "Cancel run" }) as HTMLButtonElement)
          .disabled,
      ).toBe(true);
    });
    fireEvent.click(screen.getByRole("button", { name: "Pause" }));
    expect(api.pauseRun).toHaveBeenCalledTimes(1);

    const paused = runWith({ state: "paused", pause_reason: "user" });
    await act(async () => {
      resolvePause(paused);
    });
    await waitFor(() => {
      expect(onUpdated).toHaveBeenCalledWith(paused);
      expect(screen.getByTestId("store-run-state").textContent).toBe("paused");
    });
    expect(screen.getByRole("button", { name: "Resume" })).toBeTruthy();
  });

  it("resumes paused runs with resumeRun once and updates the store", async () => {
    const api = new MockApi();
    const pausedRunId = "run-paused-resume";
    const paused = api.seedRun({
      run_id: pausedRunId,
      state: "paused",
      pause_reason: "user",
    });
    const resumeSpy = vi.spyOn(api, "resumeRun");
    render(
      <Providers api={api}>
        <RunControls run={paused} />
        <StoreStateProbe runId={pausedRunId} />
      </Providers>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("store-run-state").textContent).toBe("paused");
    });
    const resume = screen.getByRole("button", {
      name: "Resume",
    }) as HTMLButtonElement;
    fireEvent.click(resume);
    fireEvent.click(resume);
    await waitFor(() => {
      expect(resumeSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId("store-run-state").textContent).toBe("running");
    });
    expect(resumeSpy).toHaveBeenCalledWith(paused.run_id);
  });

  it("shows a failed cancel error without changing the run state tag", async () => {
    const api = new MockApi();
    vi.spyOn(api, "cancelRun").mockRejectedValueOnce({
      code: "invalid_state",
      message: "Run is already terminal",
      field: "run_id",
    });
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/overview`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(await screen.findByText("Running")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel run" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain("partial results are kept");
    expect(dialog.textContent).toContain("cannot be resumed");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm cancel" }),
    );
    expect(await screen.findByText("Run is already terminal")).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(screen.getByText("Running")).toBeTruthy();
    expect(screen.queryByText("Cancelled")).toBeNull();
  });

  it("shows distinct pause_reason copy including storage path, error, and resume guidance", async () => {
    const api = new MockApi();
    const view = render(
      <Providers api={api}>
        <RunControls
          run={runWith({ state: "paused", pause_reason: "user" })}
        />
      </Providers>,
    );
    expect(screen.getByText("Paused by you")).toBeTruthy();
    expect(
      screen.getByText(/paused by you\. Choose Resume/i),
    ).toBeTruthy();

    view.rerender(
      <Providers api={api}>
        <RunControls
          run={runWith({ state: "paused", pause_reason: "app_close" })}
        />
      </Providers>,
    );
    expect(screen.getByText("Paused when app closed")).toBeTruthy();
    expect(
      screen.getByText(/app closed while this run was active/i),
    ).toBeTruthy();

    const storageRun = api.seedRun({
      run_id: "run-storage",
      state: "paused",
      pause_reason: "storage_error",
      error_summary: "disk full during manifest write",
      output_dir: "C:\\Broken\\Runs\\storage-run",
    });
    view.rerender(
      <Providers api={api}>
        <RunControls run={storageRun} />
      </Providers>,
    );
    expect(screen.getByText("Paused: storage error")).toBeTruthy();
    expect(
      screen.getByText(/disk full during manifest write/),
    ).toBeTruthy();
    expect(screen.getByText(/C:\\Broken\\Runs\\storage-run/)).toBeTruthy();
    expect(
      screen.getByText(/Fix the storage path before resuming/),
    ).toBeTruthy();
    view.unmount();

    window.history.replaceState(
      null,
      "",
      `#/runs/${storageRun.run_id}/overview`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(await screen.findByText("Paused: storage error")).toBeTruthy();
    expect(
      await screen.findByText(/disk full during manifest write/),
    ).toBeTruthy();
    expect(
      screen.getAllByText(/C:\\Broken\\Runs\\storage-run/).length,
    ).toBeGreaterThan(0);
    expect(
      screen.getByText(/Fix the storage path before resuming/),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: "Resume" })).toBeTruthy();
  });
});
