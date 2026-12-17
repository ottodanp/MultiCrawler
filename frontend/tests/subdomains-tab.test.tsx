import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { SubdomainsTab } from "@/features/runs/SubdomainsTab";
import {
  fixtureRunIds,
  fixtureSubdomainBlog,
  fixtureSubdomainExcluded,
  fixtureSubdomainList,
  fixtureSubdomainRoot,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { SubdomainList } from "@/lib/ipc/types";

async function renderAppAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

describe("Run details tabs and SubdomainsTab", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("opens the hash tab, updates the hash when switching tabs, and falls back to overview for unknown tabs", async () => {
    const api = new MockApi();
    const base = `#/runs/${fixtureRunIds.primary}`;
    await renderAppAt(api, `${base}/subdomains`);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(
      (await screen.findByRole("tab", { name: "subdomains" })).getAttribute(
        "aria-selected",
      ),
    ).toBe("true");
    expect(
      await screen.findByRole("table", { name: "Active subdomains" }),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "links" }));
    await waitFor(() => {
      expect(window.location.hash).toBe(`${base}/links`);
    });
    expect(
      screen.getByRole("tab", { name: "links" }).getAttribute("aria-selected"),
    ).toBe("true");

    act(() => {
      window.location.hash = `${base}/not-a-tab`;
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    await waitFor(() => {
      expect(
        screen.getByRole("tab", { name: "overview" }).getAttribute(
          "aria-selected",
        ),
      ).toBe("true");
    });
    expect(await screen.findByText("Output folder")).toBeTruthy();
  });

  it("shows active counts and Exclude actions, a Root host tag, and excluded rows separately", async () => {
    const api = new MockApi();
    await renderAppAt(api, `#/runs/${fixtureRunIds.primary}/subdomains`);

    const activeTable = await screen.findByRole("table", {
      name: "Active subdomains",
    });
    const rootRow = within(activeTable)
      .getByText(fixtureSubdomainRoot.host)
      .closest("tr");
    expect(rootRow).not.toBeNull();
    expect(within(rootRow!).getByText("Root host")).toBeTruthy();
    expect(within(rootRow!).getByText("12")).toBeTruthy();
    expect(within(rootRow!).getByText("10")).toBeTruthy();
    expect(within(rootRow!).queryByRole("button", { name: "Exclude" })).toBeNull();

    const blogRow = within(activeTable)
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    expect(blogRow).not.toBeNull();
    expect(within(blogRow!).getByText("4")).toBeTruthy();
    expect(within(blogRow!).getByText("2")).toBeTruthy();
    expect(within(blogRow!).getByRole("button", { name: "Exclude" })).toBeTruthy();

    const excludedTable = await screen.findByRole("table", {
      name: "Excluded subdomains",
    });
    expect(
      within(excludedTable).getByText(fixtureSubdomainExcluded.host),
    ).toBeTruthy();
    expect(
      within(excludedTable).getByText(fixtureSubdomainExcluded.excluded_at!),
    ).toBeTruthy();
    expect(
      within(activeTable).queryByText(fixtureSubdomainExcluded.host),
    ).toBeNull();
    expect(
      within(excludedTable).queryByText(fixtureSubdomainBlog.host),
    ).toBeNull();
  });

  it("moves the row to Excluded immediately and clears only that host's pending verification", async () => {
    const api = new MockApi();
    const excludeSpy = vi.spyOn(api, "excludeSubdomain");
    await renderAppAt(api, `#/runs/${fixtureRunIds.primary}/subdomains`);

    const activeTable = await screen.findByRole("table", {
      name: "Active subdomains",
    });
    act(() => {
      api.emit({
        type: "verification_required",
        run_id: fixtureRunIds.primary,
        seq: 100,
        host: fixtureSubdomainBlog.host,
        origin: `https://${fixtureSubdomainBlog.host}`,
        attempt: 1,
        reason: "challenge",
      });
      api.emit({
        type: "verification_required",
        run_id: fixtureRunIds.completed,
        seq: 1,
        host: "other.example.test",
        origin: "https://other.example.test",
        attempt: 2,
        reason: "login",
      });
    });
    expect(await screen.findByText("Verification: 2 pending")).toBeTruthy();

    const blogRow = within(activeTable)
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    fireEvent.click(within(blogRow!).getByRole("button", { name: "Exclude" }));

    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain(fixtureSubdomainBlog.host);
    expect(dialog.textContent).toMatch(/links\/excluded\.csv/);
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm exclude" }),
    );

    await waitFor(() => {
      expect(
        within(activeTable).queryByText(fixtureSubdomainBlog.host),
      ).toBeNull();
    });
    expect(excludeSpy).toHaveBeenCalledWith(
      fixtureRunIds.primary,
      fixtureSubdomainBlog.host,
    );
    const excludedTable = screen.getByRole("table", {
      name: "Excluded subdomains",
    });
    const excludedRow = within(excludedTable)
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    expect(excludedRow).not.toBeNull();
    expect(within(excludedRow!).getByText("2026-01-15T12:05:00.000Z")).toBeTruthy();
    await waitFor(() => {
      expect(screen.getByText("Verification: 1 pending")).toBeTruthy();
    });
  });

  it("keeps the row active and shows the backend message when exclusion fails", async () => {
    const api = new MockApi();
    vi.spyOn(api, "excludeSubdomain").mockRejectedValueOnce({
      code: "invalid_state",
      message: "Host cannot be excluded right now",
      field: "host",
    });
    await renderAppAt(api, `#/runs/${fixtureRunIds.primary}/subdomains`);

    const activeTable = await screen.findByRole("table", {
      name: "Active subdomains",
    });
    const blogRow = within(activeTable)
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    fireEvent.click(within(blogRow!).getByRole("button", { name: "Exclude" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm exclude" }),
    );

    expect(
      await screen.findByText("Host cannot be excluded right now"),
    ).toBeTruthy();
    expect(
      within(activeTable).getByText(fixtureSubdomainBlog.host),
    ).toBeTruthy();
    expect(
      within(
        screen.getByRole("table", { name: "Excluded subdomains" }),
      ).queryByText(fixtureSubdomainBlog.host),
    ).toBeNull();
  });

  it("refetches after a debounced run_data_changed for subdomains only", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunSubdomains");
    render(
      <Providers api={api}>
        <SubdomainsTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    expect(
      await screen.findByRole("table", { name: "Active subdomains" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });

    listSpy.mockResolvedValueOnce({
      active: [
        { ...fixtureSubdomainRoot, discovered_urls: 77 },
        fixtureSubdomainBlog,
      ],
      excluded: fixtureSubdomainList.excluded,
    });

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 50,
        kinds: ["subdomains"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenCalledTimes(2);
      },
      { timeout: 1500 },
    );
    expect(await screen.findByText("77")).toBeTruthy();

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: "other-run",
        seq: 1,
        kinds: ["subdomains"],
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

  it("disables Exclude and Cancel controls for terminal runs", async () => {
    const api = new MockApi();
    await renderAppAt(api, `#/runs/${fixtureRunIds.primary}/subdomains`);
    const activeTable = await screen.findByRole("table", {
      name: "Active subdomains",
    });
    const blogRow = within(activeTable)
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    const excludeButton = within(blogRow!).getByRole("button", {
      name: "Exclude",
    }) as HTMLButtonElement;
    const cancelButton = screen.getByRole("button", {
      name: "Cancel run",
    }) as HTMLButtonElement;
    expect(excludeButton.disabled).toBe(false);
    expect(cancelButton.disabled).toBe(false);

    act(() => {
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
    await waitFor(() => {
      expect(screen.getByText("Completed")).toBeTruthy();
      expect(
        (
          within(blogRow!).getByRole("button", {
            name: "Exclude",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
      expect(
        (
          screen.getByRole("button", {
            name: "Cancel run",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
    });
  });

  it("shows an explanatory empty state instead of an empty table", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRunSubdomains").mockResolvedValueOnce({
      active: [],
      excluded: [],
    });
    render(
      <Providers api={api}>
        <SubdomainsTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    expect(
      await screen.findByText("No subdomains discovered yet"),
    ).toBeTruthy();
    expect(screen.getByText(/links\/excluded\.csv/)).toBeTruthy();
    expect(screen.queryByRole("table")).toBeNull();
  });

  it("truncates very long hostnames while keeping the full host accessible", async () => {
    const api = new MockApi();
    const longHost = `very-long-${"a".repeat(80)}.example.test`;
    vi.spyOn(api, "listRunSubdomains").mockResolvedValueOnce({
      active: [
        fixtureSubdomainRoot,
        { ...fixtureSubdomainBlog, host: longHost },
      ],
      excluded: [],
    });
    render(
      <Providers api={api}>
        <SubdomainsTab runId={fixtureRunIds.primary} />
      </Providers>,
    );

    const hostElement = await screen.findByText(longHost);
    expect(hostElement.textContent).toBe(longHost);
    expect(hostElement.getAttribute("title")).toBe(longHost);
    expect(hostElement.getAttribute("style")).toMatch(/ellipsis/);
  });

  it("keeps one event subscription path on embedded run details and does not resubscribe when returning to overview", async () => {
    const api = new MockApi();
    const subscribeSpy = vi.spyOn(api, "subscribeEvents");
    await renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);

    expect(await screen.findByText("Output folder")).toBeTruthy();
    const initialSubscribes = subscribeSpy.mock.calls.length;
    // One store bootstrap subscription plus RunDetail's single resubscribe;
    // the embedded RunOverview must not add another.
    expect(initialSubscribes).toBe(2);

    fireEvent.click(screen.getByRole("tab", { name: "subdomains" }));
    await screen.findByRole("table", { name: "Active subdomains" });
    expect(subscribeSpy.mock.calls.length).toBe(initialSubscribes);

    fireEvent.click(screen.getByRole("tab", { name: "overview" }));
    expect(await screen.findByText("Output folder")).toBeTruthy();
    expect(subscribeSpy.mock.calls.length).toBe(initialSubscribes);

    act(() => {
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
    expect(await screen.findByText("Completed")).toBeTruthy();
  });

  it("refetches during a sustained run_data_changed stream around the coalescing cadence", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunSubdomains");
    render(
      <Providers api={api}>
        <SubdomainsTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(
      await screen.findByRole("table", { name: "Active subdomains" }),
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
        kinds: ["subdomains"],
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
        kinds: ["subdomains"],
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
        kinds: ["subdomains"],
      });
    });
    await act(async () => {
      await wait(20);
    });

    // A 250 ms trailing debounce would be reset by every emission above and
    // would not have refetched yet; the shorter debounce fires in between.
    expect(listSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
  });

  it("discards a stale subdomain list response that resolves after exclusion commits", async () => {
    const api = new MockApi();
    let resolveStale!: (data: SubdomainList) => void;
    const stalePromise = new Promise<SubdomainList>((resolve) => {
      resolveStale = resolve;
    });
    const originalList = api.listRunSubdomains.bind(api);
    let listCalls = 0;
    const listSpy = vi
      .spyOn(api, "listRunSubdomains")
      .mockImplementation(async (runId: string) => {
        listCalls += 1;
        if (listCalls === 1) {
          return structuredClone(fixtureSubdomainList);
        }
        if (listCalls === 2) {
          return stalePromise;
        }
        return originalList(runId);
      });
    render(
      <Providers api={api}>
        <SubdomainsTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    expect(
      await screen.findByRole("table", { name: "Active subdomains" }),
    ).toBeTruthy();
    expect(listSpy).toHaveBeenCalledTimes(1);

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 50,
        kinds: ["subdomains"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenCalledTimes(2);
      },
      { timeout: 1500 },
    );

    const blogRow = within(
      screen.getByRole("table", { name: "Active subdomains" }),
    )
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    fireEvent.click(within(blogRow!).getByRole("button", { name: "Exclude" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm exclude" }),
    );
    await waitFor(() => {
      expect(
        within(
          screen.getByRole("table", { name: "Active subdomains" }),
        ).queryByText(fixtureSubdomainBlog.host),
      ).toBeNull();
    });
    expect(
      within(screen.getByRole("table", { name: "Excluded subdomains" })).getByText(
        fixtureSubdomainBlog.host,
      ),
    ).toBeTruthy();

    await act(async () => {
      resolveStale(structuredClone(fixtureSubdomainList));
      await Promise.resolve();
    });

    const activeAfter = screen.getByRole("table", {
      name: "Active subdomains",
    });
    const excludedAfter = screen.getByRole("table", {
      name: "Excluded subdomains",
    });
    expect(within(activeAfter).queryByText(fixtureSubdomainBlog.host)).toBeNull();
    expect(
      within(excludedAfter).getByText(fixtureSubdomainBlog.host),
    ).toBeTruthy();
    expect(
      within(excludedAfter).getByText(fixtureSubdomainExcluded.host),
    ).toBeTruthy();
  });
});
