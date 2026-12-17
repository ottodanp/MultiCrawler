import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Providers } from "@/components/providers";
import { FindingsTab } from "@/features/runs/FindingsTab";
import {
  FIXTURE_XSS_NAME,
  fixtureMatchRow,
  fixturePatternSet,
  fixtureRunConfigSnapshot,
  fixtureRunIds,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type {
  MatchPage,
  MatchQuery,
  MatchRow,
  ScanCoverage,
} from "@/lib/ipc/types";

const fullCoverage: ScanCoverage = {
  pages_scanned: 5,
  pages_partial: 0,
  non_text_skipped: 0,
  scan_failed: 0,
  matches_truncated: 0,
};

function matchRow(overrides: Partial<MatchRow>): MatchRow {
  return { ...fixtureMatchRow, ...overrides };
}

function renderFindings(api: MockApi) {
  return render(
    <Providers api={api}>
      <FindingsTab runId={fixtureRunIds.primary} />
    </Providers>,
  );
}

describe("FindingsTab", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("loads matches with coverage, renders exact columns as text, and sends pattern-set and debounced search queries", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunMatches");
    renderFindings(api);

    const table = await screen.findByRole("table", { name: "Findings" });
    expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {});
    for (const header of [
      "Pattern set",
      "Pattern",
      "Kind",
      "URL",
      "Host",
      "Match",
      "Context",
    ]) {
      expect(
        within(table).getByRole("columnheader", { name: header }),
      ).toBeTruthy();
    }
    expect(
      within(table).getAllByText(fixtureMatchRow.pattern_set).length,
    ).toBeGreaterThan(0);
    expect(
      within(table).getAllByText(fixtureMatchRow.pattern).length,
    ).toBeGreaterThan(0);
    expect(within(table).getByText(fixtureMatchRow.url)).toBeTruthy();
    expect(
      within(table).getAllByText(fixtureMatchRow.match).length,
    ).toBeGreaterThan(0);
    expect(within(table).getByText(fixtureMatchRow.context)).toBeTruthy();
    expect(within(table).getByText("literal")).toBeTruthy();
    expect(within(table).getByText("https://blog.example.test/news")).toBeTruthy();

    expect(screen.getByText("Pages scanned: 14")).toBeTruthy();
    expect(screen.getByText("Pages partial: 2")).toBeTruthy();
    expect(screen.getByText("Non-text skipped: 3")).toBeTruthy();
    expect(screen.getByText("Scan failed: 1")).toBeTruthy();
    expect(screen.getByText("Matches truncated: 0")).toBeTruthy();
    expect(screen.getByText("Scan coverage is partial")).toBeTruthy();

    const filterGroup = await screen.findByRole("group", {
      name: "Pattern set filter",
    });
    fireEvent.click(
      within(filterGroup).getByRole("button", { name: fixtureMatchRow.pattern_set }),
    );
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
        pattern_set: fixtureMatchRow.pattern_set,
      });
    });

    fireEvent.click(
      within(filterGroup).getByRole("button", { name: "All pattern sets" }),
    );
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {});
    });

    fireEvent.change(screen.getByLabelText("Search findings"), {
      target: { value: "api_key" },
    });
    expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {});
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
          search: "api_key",
        });
      },
      { timeout: 1500 },
    );
    expect(
      await within(screen.getByRole("table", { name: "Findings" })).findByText(
        fixtureMatchRow.url,
      ),
    ).toBeTruthy();
    expect(
      screen.queryByText("https://blog.example.test/news"),
    ).toBeNull();
  });

  it("paginates with the previous cursor, appends rows, resets on filter change, and shows end-of-list", async () => {
    const api = new MockApi();
    const rowA = matchRow({
      url: "https://docs.example.test/a",
      match: "alpha-match",
      context: "alpha context",
    });
    const rowB = matchRow({
      url: "https://docs.example.test/b",
      match: "beta-match",
      context: "beta context",
    });
    const rowC = matchRow({
      url: "https://docs.example.test/c",
      match: "gamma-match",
      context: "gamma context",
    });
    const listSpy = vi
      .spyOn(api, "listRunMatches")
      .mockImplementation(async (_runId: string, query?: MatchQuery): Promise<MatchPage> => {
        if (query?.cursor === "cursor-2") {
          return {
            items: [rowC],
            next_cursor: null,
            coverage: fullCoverage,
          };
        }
        if (query?.pattern_set === fixtureMatchRow.pattern_set) {
          return {
            items: [rowB],
            next_cursor: null,
            coverage: fullCoverage,
          };
        }
        return {
          items: [rowA, rowB],
          next_cursor: "cursor-2",
          coverage: fullCoverage,
        };
      });
    renderFindings(api);

    expect(await screen.findByText("alpha context")).toBeTruthy();
    expect(screen.getByText("beta context")).toBeTruthy();
    expect(
      screen.queryByText("End of list — all matching findings are loaded."),
    ).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        cursor: "cursor-2",
      });
    });
    expect(await screen.findByText("gamma context")).toBeTruthy();
    expect(screen.getByText("alpha context")).toBeTruthy();
    expect(
      screen.getByText("End of list — all matching findings are loaded."),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();

    const filterGroup = await screen.findByRole("group", {
      name: "Pattern set filter",
    });
    fireEvent.click(
      within(filterGroup).getByRole("button", {
        name: fixtureMatchRow.pattern_set,
      }),
    );
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
        pattern_set: fixtureMatchRow.pattern_set,
      });
    });
    expect(await screen.findByText("beta context")).toBeTruthy();
    expect(screen.queryByText("alpha context")).toBeNull();
    expect(screen.queryByText("gamma context")).toBeNull();
  });

  it("shows a partial-coverage warning empty state, a full-coverage checked state, and a nothing-scanned state", async () => {
    const partialApi = new MockApi();
    vi.spyOn(partialApi, "listRunMatches").mockResolvedValueOnce({
      items: [],
      next_cursor: null,
      coverage: {
        pages_scanned: 3,
        pages_partial: 1,
        non_text_skipped: 2,
        scan_failed: 1,
        matches_truncated: 0,
      },
    });
    const first = renderFindings(partialApi);

    expect(
      await screen.findByRole("heading", {
        name: "No matches found in partial coverage",
      }),
    ).toBeTruthy();
    expect(screen.getByText("Pages scanned: 3")).toBeTruthy();
    expect(screen.getByText("Pages partial: 1")).toBeTruthy();
    expect(screen.getByText("Non-text skipped: 2")).toBeTruthy();
    expect(screen.getByText("Scan failed: 1")).toBeTruthy();
    expect(screen.getByText("Scan coverage is partial")).toBeTruthy();
    expect(
      screen.getByText(/Coverage is partial or incomplete/),
    ).toBeTruthy();
    first.unmount();

    const fullApi = new MockApi();
    vi.spyOn(fullApi, "listRunMatches").mockResolvedValueOnce({
      items: [],
      next_cursor: null,
      coverage: fullCoverage,
    });
    const second = renderFindings(fullApi);
    expect(
      await screen.findByRole("heading", { name: "No matches found" }),
    ).toBeTruthy();
    expect(
      screen.getByText(
        /All scanned pages were checked and none matched the saved pattern sets\./,
      ),
    ).toBeTruthy();
    expect(screen.queryByText("Scan coverage is partial")).toBeNull();
    second.unmount();

    const nothingApi = new MockApi();
    vi.spyOn(nothingApi, "listRunMatches").mockResolvedValueOnce({
      items: [],
      next_cursor: null,
      coverage: {
        pages_scanned: 0,
        pages_partial: 0,
        non_text_skipped: 3,
        scan_failed: 0,
        matches_truncated: 0,
      },
    });
    renderFindings(nothingApi);
    expect(
      await screen.findByRole("heading", { name: "Nothing scanned yet" }),
    ).toBeTruthy();
    expect(
      screen.getByText(/Only successful in-scope textual page responses/),
    ).toBeTruthy();
    expect(screen.queryByText(/All scanned pages were checked/)).toBeNull();
  });

  it("renders script-like match payloads as literal text without executing markup", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRunMatches").mockResolvedValueOnce({
      items: [
        matchRow({
          pattern_set: FIXTURE_XSS_NAME,
          pattern: FIXTURE_XSS_NAME,
          match: FIXTURE_XSS_NAME,
          context: FIXTURE_XSS_NAME,
        }),
      ],
      next_cursor: null,
      coverage: fullCoverage,
    });
    const { container } = renderFindings(api);

    const table = await screen.findByRole("table", { name: "Findings" });
    const literalNodes = within(table).getAllByText(FIXTURE_XSS_NAME);
    expect(literalNodes.length).toBeGreaterThan(0);
    expect(literalNodes[0]?.textContent).toBe(FIXTURE_XSS_NAME);
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    expect(
      (window as unknown as Record<string, unknown>).__multicrawler_xss,
    ).toBeUndefined();
  });

  it("refetches the visible Findings tab after debounced matches data changes and withholds excluded-host matches", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunMatches");
    renderFindings(api);

    const table = await screen.findByRole("table", { name: "Findings" });
    expect(
      within(table).getByText("https://blog.example.test/news"),
    ).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });

    await act(async () => {
      await api.excludeSubdomain(fixtureRunIds.primary, "blog.example.test");
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 50,
        kinds: ["matches"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenCalledTimes(2);
      },
      { timeout: 1500 },
    );
    const refreshed = await screen.findByRole("table", { name: "Findings" });
    expect(
      within(refreshed).getByText(fixtureMatchRow.url),
    ).toBeTruthy();
    expect(
      within(refreshed).queryByText("https://blog.example.test/news"),
    ).toBeNull();

    await act(async () => {
      api.emit({
        type: "run_data_changed",
        run_id: "other-run",
        seq: 1,
        kinds: ["matches"],
      });
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 51,
        kinds: ["links"],
      });
    });
    await new Promise((resolve) => setTimeout(resolve, 350));
    expect(listSpy).toHaveBeenCalledTimes(2);
  });

  it("retries a failed configuration snapshot load to recover pattern-set filter options", async () => {
    const api = new MockApi();
    const configSpy = vi
      .spyOn(api, "getRunConfig")
      .mockRejectedValueOnce({
        code: "storage_error",
        message: "config unavailable",
        field: null,
      });
    renderFindings(api);

    expect(
      await screen.findByText(
        /Could not load pattern-set filter options: config unavailable/,
      ),
    ).toBeTruthy();
    expect(
      screen.queryByRole("group", { name: "Pattern set filter" }),
    ).toBeNull();

    fireEvent.click(
      screen.getByRole("button", { name: "Retry filter options" }),
    );
    const filterGroup = await screen.findByRole("group", {
      name: "Pattern set filter",
    });
    expect(
      within(filterGroup).getByRole("button", {
        name: fixtureMatchRow.pattern_set,
      }),
    ).toBeTruthy();
    expect(configSpy).toHaveBeenCalledTimes(2);
  });

  it("does not let a stale load-more response clear a newer pending load-more state", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getRunConfig").mockResolvedValue({
      ...fixtureRunConfigSnapshot,
      pattern_sets: [
        fixturePatternSet,
        {
          ...fixturePatternSet,
          pattern_set_id: "0193f0c0-0000-7000-8000-000000000102",
          name: "Other set",
        },
      ],
    });
    const rowA = matchRow({
      url: "https://docs.example.test/first",
      match: "first",
      context: "first context",
    });
    const rowB = matchRow({
      url: "https://docs.example.test/other",
      match: "other",
      context: "other context",
    });
    const rowC = matchRow({
      url: "https://docs.example.test/stale",
      match: "stale",
      context: "stale context",
    });
    const rowD = matchRow({
      url: "https://docs.example.test/newer",
      match: "newer",
      context: "newer context",
    });
    let resolveStale!: (page: MatchPage) => void;
    let resolveNewer!: (page: MatchPage) => void;
    const stalePromise = new Promise<MatchPage>((resolve) => {
      resolveStale = resolve;
    });
    const newerPromise = new Promise<MatchPage>((resolve) => {
      resolveNewer = resolve;
    });
    const listSpy = vi
      .spyOn(api, "listRunMatches")
      .mockImplementation(
        async (_runId: string, query?: MatchQuery): Promise<MatchPage> => {
          if (query?.cursor === "cursor-1") {
            return stalePromise;
          }
          if (query?.cursor === "cursor-2") {
            return newerPromise;
          }
          if (query?.pattern_set === "Other set") {
            return {
              items: [rowB],
              next_cursor: "cursor-2",
              coverage: fullCoverage,
            };
          }
          return {
            items: [rowA],
            next_cursor: "cursor-1",
            coverage: fullCoverage,
          };
        },
      );
    renderFindings(api);

    expect(await screen.findByText("first context")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        cursor: "cursor-1",
      });
    });

    const filterGroup = await screen.findByRole("group", {
      name: "Pattern set filter",
    });
    fireEvent.click(
      within(filterGroup).getByRole("button", { name: "Other set" }),
    );
    expect(await screen.findByText("other context")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        pattern_set: "Other set",
        cursor: "cursor-2",
      });
    });
    expect(
      (screen.getByRole("button", { name: "Load more" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);

    await act(async () => {
      resolveStale({
        items: [rowC],
        next_cursor: null,
        coverage: fullCoverage,
      });
    });
    await waitFor(() => {
      expect(screen.queryByText("stale context")).toBeNull();
    });
    expect(
      (screen.getByRole("button", { name: "Load more" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);

    await act(async () => {
      resolveNewer({
        items: [rowD],
        next_cursor: null,
        coverage: fullCoverage,
      });
    });
    expect(await screen.findByText("newer context")).toBeTruthy();
  });

  it("shows a load error with retry", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunMatches")
      .mockRejectedValueOnce({
        code: "storage_error",
        message: "run database unavailable",
        field: null,
      });
    renderFindings(api);

    expect(await screen.findByText("run database unavailable")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByRole("table", { name: "Findings" }),
    ).toBeTruthy();
    expect(listSpy).toHaveBeenCalledTimes(2);
  });
});
