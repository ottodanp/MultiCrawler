import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Providers } from "@/components/providers";
import { HistoryView } from "@/features/history/HistoryView";
import { fixtureRunSummary, fixtureSiteInput } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { ListRunsQuery, RunSummary } from "@/lib/ipc/types";

function runFixture(overrides: Partial<RunSummary>): RunSummary {
  return {
    ...structuredClone(fixtureRunSummary),
    progress: {
      ...structuredClone(fixtureRunSummary.progress),
      done: 7,
      failed: 2,
    },
    ...overrides,
  };
}

function renderHistory(api: MockApi) {
  return render(
    <Providers api={api}>
      <HistoryView />
    </Providers>,
  );
}

function rowFor(text: string): HTMLElement {
  const row = screen.getByText(text).closest("tr");
  if (!row) {
    throw new Error(`No row for ${text}`);
  }
  return row;
}

describe("History view", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("renders every state label, distinct pause copy, progress, output, and open-folder action without auto-resuming", async () => {
    const api = new MockApi();
    const pausedUser = api.seedRun(
      runFixture({
        run_id: "run-user",
        site_name: "User Paused",
        root_url: "https://user.test/",
        registrable_domain: "user.test",
        state: "paused",
        pause_reason: "user",
        started_at: "2026-01-15T12:01:00.000Z",
        output_dir: "C:\\Runs\\user",
      }),
    );
    api.seedRun(
      runFixture({
        run_id: "run-close",
        site_name: "Closed Paused",
        root_url: "https://closed.test/",
        registrable_domain: "closed.test",
        state: "paused",
        pause_reason: "app_close",
        output_dir: "C:\\Runs\\closed",
      }),
    );
    api.seedRun(
      runFixture({
        run_id: "run-storage",
        site_name: "Storage Paused",
        root_url: "https://storage.test/",
        registrable_domain: "storage.test",
        state: "paused",
        pause_reason: "storage_error",
        error_summary: "disk full during export",
        output_dir: "C:\\Broken\\storage",
      }),
    );
    const errored = api.seedRun(
      runFixture({
        run_id: "run-errors",
        site_name: "Errors Site",
        root_url: "https://errors.test/",
        registrable_domain: "errors.test",
        state: "completed_with_errors",
        started_at: "2026-01-15T12:02:00.000Z",
        output_dir: "C:\\Runs\\errors",
      }),
    );
    const resumeSpy = vi.spyOn(api, "resumeRun");
    const openFolderSpy = vi.spyOn(api, "openRunFolder");
    renderHistory(api);

    expect(await screen.findByText("Errors Site")).toBeTruthy();
    expect(
      within(rowFor("Errors Site")).getByText("Completed with errors"),
    ).toBeTruthy();
    expect(screen.getByText("User Paused")).toBeTruthy();
    expect(screen.getByText("Closed Paused")).toBeTruthy();
    expect(screen.getByText("Storage Paused")).toBeTruthy();
    expect(screen.getByText("Paused by you")).toBeTruthy();
    expect(screen.getByText("Paused when app closed")).toBeTruthy();
    expect(screen.getByText("Paused: storage error")).toBeTruthy();
    expect(screen.getByText(/disk full during export/)).toBeTruthy();
    expect(
      screen.getAllByText(/C:\\Broken\\storage/).length,
    ).toBeGreaterThan(0);
    expect(
      screen.getByText(/Fix the storage path before resuming/),
    ).toBeTruthy();
    expect(screen.getByText("2026-01-15T12:01:00.000Z")).toBeTruthy();
    expect(screen.getAllByText(/Done 7/).length).toBeGreaterThan(0);
    expect(screen.getByText("C:\\Runs\\errors")).toBeTruthy();
    expect(resumeSpy).not.toHaveBeenCalled();

    const row = rowFor("Errors Site");
    fireEvent.click(within(row).getByRole("button", { name: "Open folder" }));
    await waitFor(() => {
      expect(openFolderSpy).toHaveBeenCalledTimes(1);
    });
    expect(openFolderSpy).toHaveBeenCalledWith(errored.run_id);
    expect(openFolderSpy.mock.calls[0]).toHaveLength(1);
    expect(screen.getByText(pausedUser.site_name)).toBeTruthy();
  });

  it("surfaces open-folder errors via toast", async () => {
    const api = new MockApi();
    const run = api.seedRun(
      runFixture({
        run_id: "run-folder-error",
        site_name: "Folder Error Site",
        state: "completed",
      }),
    );
    vi.spyOn(api, "openRunFolder").mockRejectedValueOnce({
      code: "not_found",
      message: "folder unavailable",
      field: "run_id",
    });
    renderHistory(api);
    expect(await screen.findByText("Folder Error Site")).toBeTruthy();
    fireEvent.click(
      within(rowFor("Folder Error Site")).getByRole("button", {
        name: "Open folder",
      }),
    );
    expect(
      await screen.findByText("Could not open folder: folder unavailable"),
    ).toBeTruthy();
    expect(run.run_id).toBe("run-folder-error");
  });

  it("filters by every contract state and host, resets rows/pagination, and surfaces backend field errors", async () => {
    const api = new MockApi();
    api.seedRun(
      runFixture({
        run_id: "run-errors",
        site_name: "Errors Site",
        root_url: "https://errors.test/",
        registrable_domain: "errors.test",
        state: "completed_with_errors",
      }),
    );
    api.seedRun(
      runFixture({
        run_id: "run-host",
        site_name: "Host Filter Target",
        root_url: "https://host.test/",
        registrable_domain: "host.test",
        state: "completed",
      }),
    );
    const listSpy = vi.spyOn(api, "listRuns");
    renderHistory(api);
    expect(await screen.findByText("Errors Site")).toBeTruthy();

    const stateSelect = screen.getByLabelText(
      "State filter",
    ) as HTMLSelectElement;
    expect(
      Array.from(stateSelect.options).map((option) => option.value),
    ).toEqual([
      "",
      "queued",
      "running",
      "awaiting_verification",
      "paused",
      "interrupted",
      "cancelled",
      "completed",
      "completed_with_errors",
      "failed",
    ]);

    fireEvent.change(stateSelect, {
      target: { value: "completed_with_errors" },
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        state: "completed_with_errors",
      });
    });
    await waitFor(() => {
      expect(screen.getByText("Errors Site")).toBeTruthy();
      expect(screen.queryByText("Host Filter Target")).toBeNull();
    });
    expect(screen.getByRole("cell", { name: "Completed with errors" })).toBeTruthy();

    const hostInput = screen.getByLabelText("Host filter") as HTMLInputElement;
    fireEvent.change(hostInput, { target: { value: "host.test" } });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        state: "completed_with_errors",
        host: "host.test",
      });
    });

    fireEvent.change(stateSelect, { target: { value: "" } });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({ host: "host.test" });
    });
    await waitFor(() => {
      expect(screen.getByText("Host Filter Target")).toBeTruthy();
      expect(screen.queryByText("Errors Site")).toBeNull();
    });

    vi.spyOn(api, "listRuns").mockRejectedValueOnce({
      code: "validation_error",
      message: "Host filter is invalid",
      field: "host",
    });
    fireEvent.change(hostInput, { target: { value: "bad host" } });
    expect(await screen.findByText("Host filter is invalid")).toBeTruthy();
  });

  it("paginates with cursors, appends rows, resets on filter changes, and shows empty/end states", async () => {
    const api = new MockApi();
    const first = api.seedRun(
      runFixture({
        run_id: "page-1",
        site_name: "First Page Site",
        root_url: "https://one.test/",
        registrable_domain: "one.test",
        state: "completed",
      }),
    );
    const second = api.seedRun(
      runFixture({
        run_id: "page-2",
        site_name: "Second Page Site",
        root_url: "https://host.test/",
        registrable_domain: "host.test",
        state: "completed",
      }),
    );
    const third = api.seedRun(
      runFixture({
        run_id: "page-3",
        site_name: "Third Page Site",
        root_url: "https://three.test/",
        registrable_domain: "three.test",
        state: "completed",
      }),
    );
    const listSpy = vi.spyOn(api, "listRuns").mockImplementation(
      async (query?: ListRunsQuery) => {
        if (query?.cursor === "cursor-2") {
          return { items: [third], next_cursor: null };
        }
        if (query?.host === "host.test") {
          return { items: [second], next_cursor: null };
        }
        if (query?.host === "none.test") {
          return { items: [], next_cursor: null };
        }
        if (query?.state === "failed") {
          return { items: [], next_cursor: null };
        }
        return { items: [first, second], next_cursor: "cursor-2" };
      },
    );
    renderHistory(api);
    expect(await screen.findByText("First Page Site")).toBeTruthy();
    expect(screen.getByText("Second Page Site")).toBeTruthy();
    expect(screen.queryByText("Third Page Site")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    expect(await screen.findByText("Third Page Site")).toBeTruthy();
    expect(listSpy).toHaveBeenCalledWith({ cursor: "cursor-2" });
    expect(screen.getByText("First Page Site")).toBeTruthy();
    expect(screen.getByText("Second Page Site")).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();
    });
    expect(screen.getByText("End of history.")).toBeTruthy();

    const hostInput = screen.getByLabelText("Host filter") as HTMLInputElement;
    fireEvent.change(hostInput, { target: { value: "host.test" } });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({ host: "host.test" });
    });
    await waitFor(() => {
      expect(screen.getByText("Second Page Site")).toBeTruthy();
      expect(screen.queryByText("First Page Site")).toBeNull();
      expect(screen.queryByText("Third Page Site")).toBeNull();
    });

    fireEvent.change(hostInput, { target: { value: "none.test" } });
    expect(
      await screen.findByText("No runs match these filters."),
    ).toBeTruthy();
    expect(screen.queryByText("Second Page Site")).toBeNull();
  });

  it("refreshes the visible page on run_finished while preserving active filters", async () => {
    const api = new MockApi();
    const run = api.seedRun(
      runFixture({
        run_id: "run-refresh-history",
        site_name: "Refresh History Site",
        root_url: "https://refresh.test/",
        registrable_domain: "refresh.test",
        state: "completed_with_errors",
      }),
    );
    const listSpy = vi.spyOn(api, "listRuns");
    renderHistory(api);
    expect(await screen.findByText("Refresh History Site")).toBeTruthy();
    const stateSelect = screen.getByLabelText(
      "State filter",
    ) as HTMLSelectElement;
    fireEvent.change(stateSelect, {
      target: { value: "completed_with_errors" },
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        state: "completed_with_errors",
      });
    });
    const callsBefore = listSpy.mock.calls.length;
    act(() => {
      api.emit({
        type: "run_finished",
        run_id: run.run_id,
        seq: 1,
        state: "completed",
        output_dir: run.output_dir,
        progress: { ...structuredClone(fixtureRunSummary.progress), done: 12 },
      });
    });
    await waitFor(() => {
      expect(listSpy.mock.calls.length).toBeGreaterThan(callsBefore);
      expect(listSpy).toHaveBeenLastCalledWith({
        state: "completed_with_errors",
      });
    });
    expect(stateSelect.value).toBe("completed_with_errors");
  });

  it("does not get stuck loading when the host input is typed and reverted within the debounce window", async () => {
    const api = new MockApi();
    api.seedRun(
      runFixture({
        run_id: "run-revert-filter",
        site_name: "Revert Filter Site",
        root_url: "https://revert.test/",
        registrable_domain: "revert.test",
        state: "completed",
      }),
    );
    renderHistory(api);
    expect(await screen.findByText("Revert Filter Site")).toBeTruthy();
    const listSpy = vi.spyOn(api, "listRuns");
    const callsBefore = listSpy.mock.calls.length;
    const hostInput = screen.getByLabelText("Host filter") as HTMLInputElement;
    fireEvent.change(hostInput, { target: { value: "temporary" } });
    fireEvent.change(hostInput, { target: { value: "" } });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 250));
    });
    expect(hostInput.value).toBe("");
    expect(screen.queryByText("Loading run history…")).toBeNull();
    expect(screen.getByText("Revert Filter Site")).toBeTruthy();
    expect(listSpy.mock.calls.length).toBe(callsBefore);
  });

  it("removes rows from History when row controls move them outside the active state filter", async () => {
    const api = new MockApi();
    api.seedRun(
      runFixture({
        run_id: "filter-paused-1",
        site_name: "Paused One",
        root_url: "https://paused-one.test/",
        registrable_domain: "paused-one.test",
        state: "paused",
        pause_reason: "user",
      }),
    );
    api.seedRun(
      runFixture({
        run_id: "filter-paused-2",
        site_name: "Paused Two",
        root_url: "https://paused-two.test/",
        registrable_domain: "paused-two.test",
        state: "paused",
        pause_reason: "user",
      }),
    );
    api.seedRun(
      runFixture({
        run_id: "filter-awaiting-1",
        site_name: "Awaiting One",
        root_url: "https://awaiting-one.test/",
        registrable_domain: "awaiting-one.test",
        state: "awaiting_verification",
      }),
    );
    const listSpy = vi.spyOn(api, "listRuns");
    renderHistory(api);
    expect(await screen.findByText("Paused One")).toBeTruthy();
    const stateSelect = screen.getByLabelText(
      "State filter",
    ) as HTMLSelectElement;
    fireEvent.change(stateSelect, { target: { value: "paused" } });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({ state: "paused" });
    });
    expect(await screen.findByText("Paused One")).toBeTruthy();
    expect(screen.getByText("Paused Two")).toBeTruthy();
    expect(screen.queryByText("Awaiting One")).toBeNull();

    fireEvent.click(
      within(rowFor("Paused One")).getByRole("button", { name: "Resume" }),
    );
    await waitFor(() => {
      expect(screen.queryByText("Paused One")).toBeNull();
    });
    expect(screen.getByText("Paused Two")).toBeTruthy();

    fireEvent.click(
      within(rowFor("Paused Two")).getByRole("button", { name: "Cancel run" }),
    );
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm cancel" }),
    );
    await waitFor(() => {
      expect(screen.queryByText("Paused Two")).toBeNull();
    });
    expect(
      await screen.findByText("No runs match these filters."),
    ).toBeTruthy();

    fireEvent.change(stateSelect, {
      target: { value: "awaiting_verification" },
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        state: "awaiting_verification",
      });
    });
    expect(await screen.findByText("Awaiting One")).toBeTruthy();
    fireEvent.click(
      within(rowFor("Awaiting One")).getByRole("button", { name: "Pause" }),
    );
    await waitFor(() => {
      expect(screen.queryByText("Awaiting One")).toBeNull();
    });
    expect(
      await screen.findByText("No runs match these filters."),
    ).toBeTruthy();
  });

  it("keeps MockApi listRuns filters and cursor pagination deterministic", async () => {
    const api = new MockApi();
    api.seedRun(
      runFixture({
        run_id: "api-errors",
        site_name: "API Errors",
        root_url: "https://api-errors.test/",
        registrable_domain: "api-errors.test",
        state: "completed_with_errors",
      }),
    );
    api.seedRun(
      runFixture({
        run_id: "api-host",
        site_name: "API Host",
        root_url: "https://api-host.test/",
        registrable_domain: "api-host.test",
        state: "completed",
      }),
    );
    const errored = await api.listRuns({ state: "completed_with_errors" });
    expect(errored.items.some((run) => run.run_id === "api-errors")).toBe(true);
    expect(errored.items.every((run) => run.state === "completed_with_errors")).toBe(true);
    const host = await api.listRuns({ host: "api-host.test" });
    expect(host.items).toHaveLength(1);
    expect(host.items[0]?.run_id).toBe("api-host");
    const page1 = await api.listRuns({ limit: 1 });
    expect(page1.items).toHaveLength(1);
    expect(page1.next_cursor).not.toBeNull();
    const page2 = await api.listRuns({ limit: 1, cursor: page1.next_cursor ?? undefined });
    expect(page2.items).toHaveLength(1);
    expect(page2.items[0]?.run_id).not.toBe(page1.items[0]?.run_id);
  });

  it("saves a new site fixture shape for unique host filters", async () => {
    const api = new MockApi();
    const site = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      name: "History fixture site",
      root_url: "https://history-fixture.test/",
    });
    expect(site.registrable_domain).toBe("history-fixture.test");
  });

  it("navigates to the chart tab from the History View chart action", async () => {
    const api = new MockApi();
    const run = api.seedRun(
      runFixture({
        run_id: "run-history-chart",
        site_name: "History Chart Site",
        state: "completed",
        started_at: "2026-01-15T12:00:00.000Z",
        finished_at: "2026-01-15T12:30:00.000Z",
      }),
    );
    renderHistory(api);
    expect(await screen.findByText("History Chart Site")).toBeTruthy();
    const row = rowFor("History Chart Site");
    expect(within(row).getByRole("button", { name: "Open folder" })).toBeTruthy();
    fireEvent.click(within(row).getByRole("button", { name: "View chart" }));
    await waitFor(() => {
      expect(window.location.hash).toBe(`#/runs/${run.run_id}/chart`);
    });
  });
});
