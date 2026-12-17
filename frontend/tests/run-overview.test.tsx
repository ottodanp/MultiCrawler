import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Providers } from "@/components/providers";
import { RunOverview } from "@/features/runs/RunOverview";
import {
  fixtureRunIds,
  fixtureRunSummary,
  fixtureSiteDocs,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { RunProgressEvent, RunStateChangedEvent } from "@/lib/ipc/types";

function counterValue(label: string): string {
  const labelNode = screen.getByText(label);
  const tile = labelNode.parentElement;
  if (!tile) {
    throw new Error(`No tile for ${label}`);
  }
  return tile.textContent ?? "";
}

describe("RunOverview", () => {
  it("loads the run snapshot, calls getRun and listRunLogs, and pages older logs", async () => {
    const api = new MockApi();
    const getRunSpy = vi.spyOn(api, "getRun");
    const getConfigSpy = vi.spyOn(api, "getRunConfig");
    const listLogsSpy = vi.spyOn(api, "listRunLogs");
    render(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );

    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();
    expect(getRunSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    expect(getConfigSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    expect(listLogsSpy).toHaveBeenCalledWith(fixtureRunIds.primary);

    expect(screen.getByText("Running")).toBeTruthy();
    expect(screen.getByText("Output folder")).toBeTruthy();
    expect(screen.getByText(fixtureRunSummary.output_dir)).toBeTruthy();
    expect(screen.getByText("Configuration snapshot")).toBeTruthy();
    expect(screen.getByText("Registrable domain and all subdomains")).toBeTruthy();
    expect(screen.getByText("Sensitive markers")).toBeTruthy();
    expect(counterValue("Queued")).toContain("2");
    expect(counterValue("In flight")).toContain("1");
    expect(counterValue("Done")).toContain("14");
    expect(counterValue("Failed")).toContain("1");
    expect(counterValue("Skipped")).toContain("2");
    expect(counterValue("Excluded")).toContain("1");
    expect(counterValue("Active hosts")).toContain("2");
    expect(counterValue("Pages/sec")).toContain("3.5");

    expect(await screen.findByText("Fetched https://docs.example.test/")).toBeTruthy();
    expect(screen.getByText("Scanned page content")).toBeTruthy();
    expect(screen.getByText("Skipped /private/ by exclude pattern")).toBeTruthy();
    expect(screen.queryByText("Run queued")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Load older" }));
    expect(await screen.findByText("Run queued")).toBeTruthy();
    expect(screen.getByText("Run started")).toBeTruthy();
    expect(listLogsSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
      cursor: "logs:2",
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Load older" })).toBeNull();
    });
  });

  it("applies live events, discards stale seq, and updates state and logs", async () => {
    const api = new MockApi();
    render(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );
    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();
    expect(counterValue("Done")).toContain("14");

    const progressEvent: RunProgressEvent = {
      type: "run_progress",
      run_id: fixtureRunIds.primary,
      seq: 10,
      state: "running",
      queued: 1,
      in_flight: 2,
      done: 20,
      failed: 3,
      skipped: 4,
      excluded: 5,
      pages_per_second: 5.5,
      active_hosts: 4,
    };
    act(() => {
      api.emit(progressEvent);
    });
    await waitFor(() => {
      expect(counterValue("Done")).toContain("20");
      expect(counterValue("Pages/sec")).toContain("5.5");
    });

    // Same and older seq values must be discarded.
    act(() => {
      api.emit({ ...progressEvent, done: 999 });
      api.emit({ ...progressEvent, seq: 9, done: 999 });
    });
    expect(counterValue("Done")).toContain("20");
    expect(screen.queryByText(/999/)).toBeNull();

    const pausedEvent: RunStateChangedEvent = {
      type: "run_state_changed",
      run_id: fixtureRunIds.primary,
      seq: 11,
      state: "paused",
      at: "2026-01-15T12:10:00.000Z",
      pause_reason: "user",
      error_summary: null,
    };
    act(() => {
      api.emit(pausedEvent);
    });
    expect(await screen.findByText("Paused by you")).toBeTruthy();
    expect(screen.getByText("Paused")).toBeTruthy();

    const logEvent = {
      type: "run_log" as const,
      run_id: fixtureRunIds.primary,
      seq: 12,
      entries: [
        {
          seq: 6,
          at: "2026-01-15T12:10:01.000Z",
          level: "error" as const,
          message: "<script>window.__run_log_xss=1</script> live line",
        },
      ],
    };
    act(() => {
      api.emit(logEvent);
    });
    const liveLine = await screen.findByText(
      "<script>window.__run_log_xss=1</script> live line",
    );
    expect(liveLine.textContent).toBe(
      "<script>window.__run_log_xss=1</script> live line",
    );

    act(() => {
      api.emit({
        type: "run_finished",
        run_id: fixtureRunIds.primary,
        seq: 13,
        state: "completed",
        output_dir: "C:\\runs\\finished",
        progress: {
          queued: 0,
          in_flight: 0,
          done: 25,
          failed: 3,
          skipped: 4,
          excluded: 5,
          pages_per_second: null,
          active_hosts: 2,
          in_flight_requests: 0,
          downloaded_bytes: 0,
          uploaded_bytes: 0,
        },
      });
    });
    await waitFor(() => {
      expect(screen.getByText("Completed")).toBeTruthy();
      expect(screen.getByText("C:\\runs\\finished")).toBeTruthy();
      expect(counterValue("Done")).toContain("25");
    });
  });

  it("resubscribes and repairs missed events from command snapshots on remount", async () => {
    const api = new MockApi();
    const getRunSpy = vi.spyOn(api, "getRun");
    const listLogsSpy = vi.spyOn(api, "listRunLogs");
    const subscribeSpy = vi.spyOn(api, "subscribeEvents");

    const { rerender } = render(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );
    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();
    await waitFor(() => {
      expect(getRunSpy).toHaveBeenCalledTimes(1);
      expect(listLogsSpy).toHaveBeenCalledTimes(1);
    });
    const initialSubscribes = subscribeSpy.mock.calls.length;

    const completedSnapshot = {
      ...structuredClone(fixtureRunSummary),
      state: "completed" as const,
      progress: {
        queued: 0,
        in_flight: 0,
        done: 42,
        failed: 0,
        skipped: 2,
        excluded: 1,
        pages_per_second: null,
        active_hosts: 2,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
      },
    };
    getRunSpy.mockResolvedValueOnce(completedSnapshot);

    rerender(
      <Providers api={api}>
        <div>between views</div>
      </Providers>,
    );
    rerender(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );

    await waitFor(() => {
      expect(getRunSpy).toHaveBeenCalledTimes(2);
      expect(listLogsSpy).toHaveBeenCalledTimes(2);
      expect(subscribeSpy.mock.calls.length).toBeGreaterThan(initialSubscribes);
    });
    expect(await screen.findByText("Completed")).toBeTruthy();
    expect(counterValue("Done")).toContain("42");
  });

  it("opens the run root and logs folders, and shows a toast on folder errors", async () => {
    const api = new MockApi();
    const openFolderSpy = vi.spyOn(api, "openRunFolder");
    render(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );
    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Open folder" }));
    await waitFor(() => {
      expect(openFolderSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    });

    fireEvent.click(screen.getByRole("button", { name: "Open logs" }));
    await waitFor(() => {
      expect(openFolderSpy).toHaveBeenCalledWith(
        fixtureRunIds.primary,
        "logs",
      );
    });

    openFolderSpy.mockRejectedValueOnce({
      code: "not_found",
      message: "Run folder is missing",
      field: null,
    });
    fireEvent.click(screen.getByRole("button", { name: "Open folder" }));
    expect(
      await screen.findByText(/Could not open folder: Run folder is missing/),
    ).toBeTruthy();
  });

  it("shows a not-found error with retry when the run cannot be loaded", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getRun").mockRejectedValueOnce({
      code: "not_found",
      message: "Run not found: missing-run",
      field: "run_id",
    });
    render(
      <Providers api={api}>
        <RunOverview runId="missing-run" navigate={vi.fn()} />
      </Providers>,
    );

    expect(await screen.findByText("Run not found: missing-run")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Back to sites" })).toBeTruthy();
  });
});
