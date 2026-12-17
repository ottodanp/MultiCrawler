import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Providers } from "@/components/providers";
import { LinksTab } from "@/features/runs/LinksTab";
import {
  fixtureLinkPage,
  fixtureLinkRow,
  fixtureLinkRowBlog,
  fixtureRunIds,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { LinkPage, LinkQuery, LinkRow } from "@/lib/ipc/types";

function linkRow(overrides: Partial<LinkRow>): LinkRow {
  return { ...fixtureLinkRow, ...overrides };
}

const rowA = linkRow({
  target_url: "https://docs.example.test/page-a",
  anchor_text: "Page A",
});
const rowB = linkRow({
  target_url: "https://docs.example.test/page-b",
  anchor_text: "Page B",
});
const rowC = linkRow({
  target_url: "https://docs.example.test/page-c",
  anchor_text: "Page C",
  source_depth: 2,
});
const externalRow = linkRow({
  target_url: "https://external.example.test/docs",
  target_host: "external.example.test",
  anchor_text: "External docs",
  kind: "link",
});
const searchRow = linkRow({
  target_url: "https://docs.example.test/alpha",
  anchor_text: "Alpha result",
});

describe("LinksTab", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("requests each classification, shows exact columns, helper copy, exclusion reasons, and the empty-anchor em dash", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunLinks");
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    const internalTable = await screen.findByRole("table", {
      name: "Internal links",
    });
    expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
      classification: "internal",
    });
    for (const header of [
      "Source URL",
      "Target URL",
      "Anchor text",
      "Kind",
      "Source depth",
    ]) {
      expect(
        within(internalTable).getByRole("columnheader", { name: header }),
      ).toBeTruthy();
    }
    expect(
      within(internalTable).queryByRole("columnheader", {
        name: "Exclusion reason",
      }),
    ).toBeNull();
    expect(
      within(internalTable).getByText(fixtureLinkRow.target_url),
    ).toBeTruthy();
    expect(within(internalTable).getByText("Reference")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "External" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "external",
      });
    });
    const externalTable = await screen.findByRole("table", {
      name: "External links",
    });
    expect(
      await within(externalTable).findByText("External docs"),
    ).toBeTruthy();
    expect(
      screen.getByText(
        "External links are recorded only and are never fetched.",
      ),
    ).toBeTruthy();
    expect(
      within(externalTable).queryByRole("columnheader", {
        name: "Exclusion reason",
      }),
    ).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Excluded" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "excluded",
      });
    });
    const excludedTable = await screen.findByRole("table", {
      name: "Excluded links",
    });
    expect(
      within(excludedTable).getByRole("columnheader", {
        name: "Exclusion reason",
      }),
    ).toBeTruthy();
    const legacyRow = (
      await within(excludedTable).findByText("https://legacy.example.test/old")
    ).closest("tr");
    expect(legacyRow).not.toBeNull();
    expect(within(legacyRow!).getByText("source_host_excluded")).toBeTruthy();
    expect(within(legacyRow!).getByText("redirect")).toBeTruthy();
    const emptyAnchor = within(legacyRow!).getByLabelText("No anchor text");
    expect(emptyAnchor.textContent).toBe("—");
    expect(
      screen.getByText(
        /Excluded rows include edges from or to excluded hosts; they move to links\/excluded\.csv/,
      ),
    ).toBeTruthy();
  });

  it("loads the next page with the previous cursor, appends rows, shows end-of-list, and resets on classification change", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRunLinks").mockImplementation(
      async (_runId: string, query: LinkQuery) => {
        if (query.classification === "external") {
          return { items: [externalRow], next_cursor: null };
        }
        if (query.cursor === "cursor-2") {
          return { items: [rowC], next_cursor: null };
        }
        return { items: [rowA, rowB], next_cursor: "cursor-2" };
      },
    );
    const listSpy = vi.mocked(api.listRunLinks);
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    expect(await screen.findByText("Page A")).toBeTruthy();
    expect(screen.getByText("Page B")).toBeTruthy();
    expect(screen.queryByText("End of list — all matching links are loaded.")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "internal",
        cursor: "cursor-2",
      });
    });
    expect(await screen.findByText("Page C")).toBeTruthy();
    expect(screen.getByText("Page A")).toBeTruthy();
    expect(
      screen.getByText("End of list — all matching links are loaded."),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "External" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
        classification: "external",
      });
    });
    expect(await screen.findByText("External docs")).toBeTruthy();
    expect(screen.queryByText("Page A")).toBeNull();
    expect(screen.queryByText("Page C")).toBeNull();
  });

  it("debounces search and resets the query to the first page", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(async (_runId: string, query: LinkQuery) => {
        if (query.search === "alpha") {
          return { items: [searchRow], next_cursor: null };
        }
        return { items: [rowA], next_cursor: null };
      });
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(await screen.findByText("Page A")).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });
    listSpy.mockClear();

    fireEvent.change(screen.getByLabelText("Search links"), {
      target: { value: "alpha" },
    });
    expect(listSpy).not.toHaveBeenCalled();

    await waitFor(
      () => {
        expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
          classification: "internal",
          search: "alpha",
        });
      },
      { timeout: 1500 },
    );
    expect(await screen.findByText("Alpha result")).toBeTruthy();
    expect(screen.queryByText("Page A")).toBeNull();
  });

  it("refetches the visible tab after a debounced run_data_changed for links only", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunLinks");
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(
      await screen.findByRole("table", { name: "Internal links" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 50,
        kinds: ["links"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenCalledTimes(2);
      },
      { timeout: 1500 },
    );
    expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
      classification: "internal",
    });

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: "other-run",
        seq: 1,
        kinds: ["links"],
      });
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 51,
        kinds: ["subdomains"],
      });
    });
    await new Promise((resolve) => setTimeout(resolve, 350));
    expect(listSpy).toHaveBeenCalledTimes(2);
  });

  it("shows loading, excluded empty-state copy, and terminal filter empty-state copy", async () => {
    const api = new MockApi();
    let resolveLinks!: (page: LinkPage) => void;
    const deferred = new Promise<LinkPage>((resolve) => {
      resolveLinks = resolve;
    });
    vi.spyOn(api, "listRunLinks").mockReturnValueOnce(deferred);
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    expect(screen.getByText("Loading links…")).toBeTruthy();
    await act(async () => {
      resolveLinks({ items: [], next_cursor: null });
    });
    expect(await screen.findByText("No Internal links")).toBeTruthy();

    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockResolvedValue({ items: [], next_cursor: null });
    fireEvent.click(screen.getByRole("button", { name: "Excluded" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "excluded",
      });
    });
    expect(await screen.findByText("No Excluded links")).toBeTruthy();
    expect(
      await screen.findByText(
        /No excluded links recorded\. Excluding a subdomain moves link edges from or to that host into links\/excluded\.csv/,
      ),
    ).toBeTruthy();
    expect(screen.queryByRole("table")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Internal" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
        classification: "internal",
      });
    });
    await act(async () => {
      api.emit({
        type: "run_state_changed",
        run_id: fixtureRunIds.primary,
        seq: 100,
        state: "completed",
        at: "2026-01-15T12:30:00.000Z",
        pause_reason: null,
        error_summary: null,
      });
    });
    expect(
      await screen.findByText(
        /URL include\/exclude patterns or robots\.txt rules may have skipped pages/,
      ),
    ).toBeTruthy();
  });

  it("renders redirect rows from the fixture without any execution or markup injection", async () => {
    const api = new MockApi();
    const xssAnchor = '<img src=x onerror="window.__links_xss=1">';
    vi.spyOn(api, "listRunLinks").mockResolvedValueOnce({
      items: [
        {
          ...fixtureLinkRow,
          target_url: "https://docs.example.test/redirect",
          anchor_text: xssAnchor,
          kind: "redirect",
          source_depth: 2,
        },
        {
          ...fixtureLinkRowBlog,
          anchor_text: "",
          kind: "redirect",
          target_url: "https://blog.example.test/redirect",
        },
      ],
      next_cursor: null,
    });
    const { container } = render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    const literal = await screen.findByText(xssAnchor);
    expect(literal.textContent).toBe(xssAnchor);
    expect(container.querySelector("img")).toBeNull();
    expect(
      (window as unknown as Record<string, unknown>).__links_xss,
    ).toBeUndefined();
    expect(screen.getAllByLabelText("No anchor text").length).toBeGreaterThan(0);
  });

  it("exposes Link classification as a toggle group with aria-pressed state", async () => {
    const api = new MockApi();
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    await screen.findByRole("table", { name: "Internal links" });

    const group = screen.getByRole("group", { name: "Link classification" });
    expect(within(group).queryByRole("tab")).toBeNull();
    expect(
      within(group)
        .getByRole("button", { name: "Internal" })
        .getAttribute("aria-pressed"),
    ).toBe("true");
    expect(
      within(group)
        .getByRole("button", { name: "External" })
        .getAttribute("aria-pressed"),
    ).toBe("false");
    expect(
      within(group)
        .getByRole("button", { name: "Excluded" })
        .getAttribute("aria-pressed"),
    ).toBe("false");

    fireEvent.click(within(group).getByRole("button", { name: "External" }));
    await waitFor(() => {
      expect(
        within(group)
          .getByRole("button", { name: "External" })
          .getAttribute("aria-pressed"),
      ).toBe("true");
    });
    expect(
      within(group)
        .getByRole("button", { name: "Internal" })
        .getAttribute("aria-pressed"),
    ).toBe("false");
  });

  it("shows search-miss copy instead of the no-excluded-links copy for an empty Excluded search", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockResolvedValue({ items: [], next_cursor: null });
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(await screen.findByText("No Internal links")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Excluded" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "excluded",
      });
    });
    expect(
      await screen.findByText(/No excluded links recorded\./),
    ).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Search links"), {
      target: { value: "missing-host" },
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
          classification: "excluded",
          search: "missing-host",
        });
      },
      { timeout: 1500 },
    );
    expect(
      await screen.findByText("No excluded links match the current search."),
    ).toBeTruthy();
    expect(screen.queryByText(/No excluded links recorded\./)).toBeNull();
  });

  it("does not let a stale load-more response clear a newer pending load-more state", async () => {
    const api = new MockApi();
    let resolveStale!: (page: LinkPage) => void;
    let resolveNewer!: (page: LinkPage) => void;
    const stalePromise = new Promise<LinkPage>((resolve) => {
      resolveStale = resolve;
    });
    const newerPromise = new Promise<LinkPage>((resolve) => {
      resolveNewer = resolve;
    });
    const newerExternalRow = linkRow({
      target_url: "https://external.example.test/newer",
      target_host: "external.example.test",
      anchor_text: "Newer external",
    });
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(
        async (_runId: string, query: LinkQuery): Promise<LinkPage> => {
          if (query.cursor === "cursor-1") {
            return stalePromise;
          }
          if (query.cursor === "cursor-2") {
            return newerPromise;
          }
          if (query.classification === "external") {
            return { items: [externalRow], next_cursor: "cursor-2" };
          }
          return { items: [rowA], next_cursor: "cursor-1" };
        },
      );
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(await screen.findByText("Page A")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "internal",
        cursor: "cursor-1",
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "External" }));
    expect(await screen.findByText("External docs")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "external",
        cursor: "cursor-2",
      });
    });
    expect(
      (screen.getByRole("button", { name: "Load more" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);

    await act(async () => {
      resolveStale({ items: [rowC], next_cursor: null });
    });
    await waitFor(() => {
      expect(screen.queryByText("Page C")).toBeNull();
    });
    expect(
      (screen.getByRole("button", { name: "Load more" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);

    await act(async () => {
      resolveNewer({ items: [newerExternalRow], next_cursor: null });
    });
    expect(await screen.findByText("Newer external")).toBeTruthy();
  });

  it("refetches during a sustained run_data_changed stream around the coalescing cadence", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunLinks");
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(
      await screen.findByRole("table", { name: "Internal links" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });

    const wait = (ms: number) =>
      new Promise<void>((resolve) => {
        setTimeout(resolve, ms);
      });
    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 50,
        kinds: ["links"],
      });
    });
    await act(async () => {
      await wait(230);
    });
    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 51,
        kinds: ["links"],
      });
    });
    await act(async () => {
      await wait(230);
    });
    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 52,
        kinds: ["links"],
      });
    });
    await act(async () => {
      await wait(20);
    });

    // A 250 ms trailing debounce would be reset by every emission above and
    // would not have refetched yet; the shorter debounce fires in between.
    expect(listSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    expect(
      await screen.findByRole("table", { name: "Internal links" }),
    ).toBeTruthy();
  });

  it("keeps the table visible during background live refresh and swaps rows on success", async () => {
    const api = new MockApi();
    let resolveRefresh!: (page: LinkPage) => void;
    const deferred = new Promise<LinkPage>((resolve) => {
      resolveRefresh = resolve;
    });
    let callCount = 0;
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(async () => {
        callCount += 1;
        if (callCount === 1) {
          return structuredClone(fixtureLinkPage);
        }
        return deferred;
      });
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    const table = await screen.findByRole("table", { name: "Internal links" });
    expect(within(table).getByText("Reference")).toBeTruthy();

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 50,
        kinds: ["links"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenCalledTimes(2);
      },
      { timeout: 1500 },
    );

    // While the refresh is pending the existing table stays rendered.
    expect(screen.getByRole("table", { name: "Internal links" })).toBe(table);
    expect(screen.queryByText("Loading links…")).toBeNull();
    expect(within(table).getByText("Reference")).toBeTruthy();

    await act(async () => {
      resolveRefresh({ items: [rowC], next_cursor: null });
    });
    expect(await screen.findByText("Page C")).toBeTruthy();
    expect(screen.queryByText("Reference")).toBeNull();
    expect(screen.getByRole("table", { name: "Internal links" })).toBe(table);
  });

  it("keeps existing rows visible and offers a non-blocking retry when live refresh fails", async () => {
    const api = new MockApi();
    let callCount = 0;
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(async () => {
        callCount += 1;
        if (callCount === 1) {
          return structuredClone(fixtureLinkPage);
        }
        if (callCount === 2) {
          throw {
            code: "transient_error",
            message: "refresh failed",
            field: null,
          };
        }
        return { items: [rowC], next_cursor: null };
      });
    render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    const table = await screen.findByRole("table", { name: "Internal links" });
    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 51,
        kinds: ["links"],
      });
    });

    expect(await screen.findByText("Could not refresh links")).toBeTruthy();
    expect(screen.getByText("refresh failed")).toBeTruthy();
    expect(screen.getByRole("table", { name: "Internal links" })).toBe(table);
    expect(within(table).getByText("Reference")).toBeTruthy();
    expect(screen.queryByText("Loading links…")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Retry refresh" }));
    expect(await screen.findByText("Page C")).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByText("Could not refresh links")).toBeNull();
    });
    expect(listSpy).toHaveBeenCalledTimes(3);
    expect(screen.getByRole("table", { name: "Internal links" })).toBe(table);
  });

  it("shows a refresh error instead of the empty state when a live refresh fails during the initial load", async () => {
    const api = new MockApi();
    let resolveInitial!: (page: LinkPage) => void;
    const deferredInitial = new Promise<LinkPage>((resolve) => {
      resolveInitial = resolve;
    });
    let callCount = 0;
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(async () => {
        callCount += 1;
        if (callCount === 1) {
          return deferredInitial;
        }
        throw {
          code: "transient_error",
          message: "refresh failed during initial load",
          field: null,
        };
      });
    const { container } = render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(screen.getByText("Loading links…")).toBeTruthy();

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 60,
        kinds: ["links"],
      });
    });
    expect(await screen.findByText("Could not refresh links")).toBeTruthy();
    expect(
      screen.getByText("refresh failed during initial load"),
    ).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(2);
    });
    expect(screen.queryByText("No Internal links")).toBeNull();
    expect(container.querySelector("[data-empty-state]")).toBeNull();
    expect(screen.queryByText("Loading links…")).toBeNull();

    // The superseded initial response cannot clear the refresh error or
    // resurrect rows after the background refresh failed.
    await act(async () => {
      resolveInitial({ items: [rowA], next_cursor: null });
    });
    expect(screen.queryByRole("table", { name: "Internal links" })).toBeNull();
    expect(screen.getByText("Could not refresh links")).toBeTruthy();
  });
});
