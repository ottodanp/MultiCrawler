import { readFileSync } from "node:fs";
import path from "node:path";
import type { ReactNode } from "react";
import { fileURLToPath } from "node:url";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { Providers } from "@/components/providers";
import { FindingsTab } from "@/features/runs/FindingsTab";
import { LinksTab } from "@/features/runs/LinksTab";
import {
  EmptyState,
  MissingFolderEmptyState,
  NoFilesEmptyState,
  NoLinksEmptyState,
  NoMatchesEmptyState,
  NoPatternSetsEmptyState,
  NoRunsEmptyState,
  NoSitesEmptyState,
  NoSubdomainsEmptyState,
  NoVerificationPendingEmptyState,
} from "@/features/runs/EmptyStates";
import { SettingsView } from "@/features/settings/SettingsView";
import { SiteList } from "@/features/sites/SiteList";
import {
  fixtureAppSettings,
  fixtureRunIds,
  fixtureScanCoverage,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";

const cssPath = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../src/app/globals.css",
);

function renderProviders(api: MockApi, children: ReactNode) {
  return render(<Providers api={api}>{children}</Providers>);
}

describe("accessibility DOM and ARIA coverage", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("exposes labelled navigation with active state and a main landmark", async () => {
    const api = new MockApi();
    renderProviders(api, <AppShell />);
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });

    expect(screen.getByRole("main")).toBeTruthy();
    const nav = screen.getByRole("navigation", { name: "Workspace" });
    for (const label of [
      "Dashboard",
      "Sites",
      "Pattern Sets",
      "History",
      "Settings",
    ]) {
      expect(within(nav).getByRole("button", { name: label })).toBeTruthy();
    }
    expect(
      within(nav)
        .getByRole("button", { name: "Dashboard" })
        .getAttribute("aria-current"),
    ).toBe("page");
    expect(
      within(nav)
        .getByRole("button", { name: "Sites" })
        .getAttribute("aria-current"),
    ).toBeNull();
    expect(
      screen.getAllByRole("button", { name: "Collapse sidebar" }).length,
    ).toBeGreaterThanOrEqual(1);

    fireEvent.click(within(nav).getByRole("button", { name: "Sites" }));
    await screen.findByRole("heading", { level: 1, name: "Sites" });
    expect(
      within(nav)
        .getByRole("button", { name: "Sites" })
        .getAttribute("aria-current"),
    ).toBe("page");
    expect(
      within(nav)
        .getByRole("button", { name: "Dashboard" })
        .getAttribute("aria-current"),
    ).toBeNull();
  });

  it("labels settings controls, keeps the root read-only, and associates inline errors", async () => {
    const api = new MockApi();
    renderProviders(api, <SettingsView />);
    const outputRoot = (await screen.findByLabelText(
      "Output root",
    )) as HTMLInputElement;
    const concurrency = screen.getByLabelText(
      "Global concurrency",
    ) as HTMLInputElement;
    expect(outputRoot.readOnly).toBe(true);
    expect(outputRoot.value).toBe(fixtureAppSettings.output_root);

    fireEvent.change(concurrency, { target: { value: "0" } });
    expect(concurrency.getAttribute("aria-invalid")).toBe("true");
    const describedBy = concurrency.getAttribute("aria-describedby") ?? "";
    expect(describedBy).toContain("settings-global-concurrency-error");
    expect(describedBy).toContain("settings-global-concurrency-description");
    expect(
      document.getElementById("settings-global-concurrency-error")?.textContent,
    ).toContain("Global concurrency must be between 1 and 128.");
    expect(
      document.getElementById("settings-global-concurrency-description")
        ?.textContent,
    ).toMatch(/applies across every active run/i);

    vi.spyOn(api, "pickOutputRoot").mockRejectedValueOnce({
      code: "dialog_error",
      message: "Native folder dialog unavailable",
      field: null,
    });
    fireEvent.click(screen.getByRole("button", { name: "Change folder" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Native folder dialog unavailable");
  });

  it("announces settings save success in a live status region and toast", async () => {
    const api = new MockApi();
    renderProviders(api, <SettingsView />);
    const concurrency = (await screen.findByLabelText(
      "Global concurrency",
    )) as HTMLInputElement;
    fireEvent.change(concurrency, { target: { value: "10" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      const statuses = screen.getAllByRole("status");
      expect(
        statuses.some((status) =>
          (status.textContent ?? "").includes("Settings saved."),
        ),
      ).toBe(true);
    });
  });

  it("wires run tabs with tab/tabpanel ARIA, arrow-key selection, and hash updates", async () => {
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/overview`,
    );
    const api = new MockApi();
    renderProviders(api, <AppShell />);
    const tablist = await screen.findByRole("tablist", {
      name: "Run sections",
    });
    const overview = within(tablist).getByRole("tab", { name: "overview" });
    expect(overview.getAttribute("aria-selected")).toBe("true");
    expect(overview.getAttribute("tabindex")).toBe("0");
    const subdomains = within(tablist).getByRole("tab", {
      name: "subdomains",
    });
    expect(subdomains.getAttribute("aria-selected")).toBe("false");
    const controls = overview.getAttribute("aria-controls");
    expect(controls).toBeTruthy();
    const panel = document.getElementById(controls ?? "");
    expect(panel?.getAttribute("role")).toBe("tabpanel");
    expect(panel?.getAttribute("aria-labelledby")).toBe(overview.id);

    overview.focus();
    fireEvent.keyDown(overview, { key: "ArrowRight" });
    await waitFor(() => {
      expect(
        screen.getByRole("tab", { name: "subdomains" }).getAttribute(
          "aria-selected",
        ),
      ).toBe("true");
    });
    await waitFor(() => {
      expect(window.location.hash).toBe(
        `#/runs/${fixtureRunIds.primary}/subdomains`,
      );
    });
  });

  it("traps focus in confirmation dialogs, closes on Escape, and returns focus to the trigger", async () => {
    const api = new MockApi();
    renderProviders(api, <SiteList />);
    const trigger = await screen.findAllByText("Example Documentation");
    expect(trigger.length).toBeGreaterThan(0);
    const deleteButton = screen.getAllByRole("button", {
      name: "Delete",
    })[0] as HTMLButtonElement;
    deleteButton.focus();
    fireEvent.click(deleteButton);

    const dialog = await screen.findByRole("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(within(dialog).getByRole("heading", { name: "Delete site" })).toBeTruthy();
    expect(dialog.contains(document.activeElement)).toBe(true);

    const dialogButtons = within(dialog).getAllByRole("button");
    const lastButton = dialogButtons[dialogButtons.length - 1];
    lastButton.focus();
    fireEvent.keyDown(lastButton, { key: "Tab" });
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).not.toBe(lastButton);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(deleteButton);
    });
  });

  it("announces verification pending changes and exposes reachable queue actions with focus restoration", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, {
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 2,
      reason: "login",
    });
    renderProviders(api, <AppShell />);
    const alert = (await screen.findByRole("button", {
      name: "Verification: 1 pending",
    })) as HTMLButtonElement;
    expect(alert.getAttribute("aria-live")).toBe("polite");
    expect(alert.getAttribute("aria-haspopup")).toBe("dialog");
    expect(alert.getAttribute("aria-expanded")).toBe("false");

    alert.focus();
    fireEvent.click(alert);
    const dialog = await screen.findByRole("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.contains(document.activeElement)).toBe(true);
    for (const label of [
      "Open browser and verify",
      "I've finished",
      "Skip this host",
      "Pause",
      "Cancel run",
    ]) {
      const button = within(dialog).getByRole("button", { name: label });
      expect(button.tagName).toBe("BUTTON");
      expect((button as HTMLButtonElement).disabled).toBe(false);
    }
    fireEvent.click(
      within(dialog).getByRole("button", {
        name: "Open browser and verify",
      }),
    );
    expect(
      await within(dialog).findByText(/Waiting for you to finish/i),
    ).toBeTruthy();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(alert);
    });
  });

  it("wires live regions for progress, log, scan coverage warning, and error toasts", async () => {
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/overview`,
    );
    const api = new MockApi();
    const view = renderProviders(api, <AppShell />);
    await screen.findByText("Output folder");
    const progress = await screen.findByRole("status", { name: "Run progress" });
    expect(progress.getAttribute("aria-live")).toBe("polite");
    expect(progress.textContent).toContain("Done");
    const log = screen.getByRole("log", { name: "Run log" });
    expect(log.getAttribute("aria-live")).toBe("polite");
    view.unmount();

    const findingsApi = new MockApi();
    renderProviders(
      findingsApi,
      <FindingsTab runId={fixtureRunIds.primary} />,
    );
    const coverage = await screen.findByRole("region", {
      name: "Scan coverage",
    });
    expect(coverage.textContent).toContain("Pages scanned: 14");
    expect(
      screen
        .getAllByRole("alert")
        .some((element) =>
          (element.textContent ?? "").includes("Scan coverage is partial"),
        ),
    ).toBe(true);
    expect(fixtureScanCoverage.pages_partial).toBeGreaterThan(0);
    view.unmount();
  });

  it("surfaces a failed folder action as an assertive toast live region", async () => {
    const api = new MockApi();
    vi.spyOn(api, "openRunFolder").mockRejectedValueOnce({
      code: "not_found",
      message: "folder unavailable",
      field: null,
    });
    window.history.replaceState(null, "", "#/history");
    renderProviders(api, <AppShell />);
    await screen.findByRole("heading", { level: 1, name: "History" });
    const openButtons = await screen.findAllByRole("button", {
      name: "Open folder",
    });
    fireEvent.click(openButtons[0]);
    const toast = await screen.findByText(
      /Could not open folder: folder unavailable/,
    );
    const alert = toast.closest('[role="alert"]');
    expect(alert).toBeTruthy();
    expect(alert?.getAttribute("aria-live")).toBe("assertive");
  });

  it("shows the no-history empty state without filters and the filtered no-match state with filters", async () => {
    const api = new MockApi();
    const view = renderProviders(
      api,
      <div>
        <NoRunsEmptyState />
      </div>,
    );
    expect(
      screen.getByRole("heading", { level: 3, name: "No run history yet." }),
    ).toBeTruthy();
    expect(
      screen.getByText(/No runs have been recorded yet\. Start a run or batch/),
    ).toBeTruthy();
    expect(screen.queryByText("No runs match these filters.")).toBeNull();
    view.unmount();

    renderProviders(
      api,
      <div>
        <NoRunsEmptyState hasFilters />
      </div>,
    );
    expect(
      screen.getByRole("heading", {
        level: 3,
        name: "No runs match these filters.",
      }),
    ).toBeTruthy();
    expect(
      screen.getByText(
        /No saved run history matches the current state or host filter/,
      ),
    ).toBeTruthy();
  });

  it("renders empty states as semantic headings with explanatory next actions", async () => {
    const api = new MockApi();
    renderProviders(
      api,
      <div>
        <NoSitesEmptyState />
        <NoPatternSetsEmptyState />
        <NoRunsEmptyState hasFilters />
        <NoMatchesEmptyState coverage={fixtureScanCoverage} />
        <NoFilesEmptyState locationLabel="saved" />
        <MissingFolderEmptyState
          locationLabel="saved"
          onBack={() => undefined}
        />
        <NoSubdomainsEmptyState />
        <NoVerificationPendingEmptyState />
        <NoLinksEmptyState
          classification="external"
          hasSearch={false}
          isTerminal={false}
        />
        <EmptyState
          title="Shared empty heading"
          description="Shared empty description."
          nextAction="Next: shared action."
        />
      </div>,
    );
    for (const title of [
      "No saved sites yet.",
      "No pattern sets saved yet.",
      "No runs match these filters.",
      "No matches found in partial coverage",
      "This folder is empty",
      "Folder missing",
      "No subdomains discovered yet",
      "No runs are waiting for verification.",
      "No External links",
      "Shared empty heading",
    ]) {
      const heading = screen.getByRole("heading", { level: 3, name: title });
      expect(heading.tagName).toBe("H3");
    }
    expect(screen.getAllByText(/^Next:/).length).toBeGreaterThanOrEqual(10);
    expect(
      screen.getByText(/Coverage is partial or incomplete/),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Back to run folder" }),
    ).toBeTruthy();
  });

  it("focuses the error boundary fallback action, renders keyboard-usable recovery, and resets the route", async () => {
    const api = new MockApi();
    let shouldThrow = true;
    function Bomb() {
      if (shouldThrow) {
        throw new Error("view exploded");
      }
      return <div>Recovered view</div>;
    }
    window.history.replaceState(null, "", "#/settings");
    renderProviders(
      api,
      <ErrorBoundary
        onReturnToDashboard={() => {
          shouldThrow = false;
        }}
      >
        <Bomb />
      </ErrorBoundary>,
    );
    const button = (await screen.findByRole("button", {
      name: "Return to Dashboard",
    })) as HTMLButtonElement;
    expect(button.tagName).toBe("BUTTON");
    expect(screen.getByRole("alert").textContent).toContain("Something went wrong");
    await waitFor(() => {
      expect(document.activeElement).toBe(button);
    });
    fireEvent.click(button);
    expect(await screen.findByText("Recovered view")).toBeTruthy();
    expect(window.location.hash).toBe("#/");
  });

  it("declares compact-rail, table-scroll, dialog-height, and reduced-motion CSS and applies narrow rail state", async () => {
    const css = readFileSync(cssPath, "utf8");
    expect(css).toMatch(/@media\s*\(max-width:\s*1179px\)/);
    expect(css).toMatch(/@media\s*\(prefers-reduced-motion:\s*reduce\)/);
    expect(css).toMatch(/animation-duration:\s*0\.01ms/);
    expect(css).toMatch(/transition-duration:\s*0\.01ms/);
    expect(css).toMatch(/\.mc-table-scroll\s*\{[^}]*overflow-x:\s*auto/);
    expect(css).toMatch(/\[role="dialog"\]\s*\{[^}]*max-height:/);
    expect(css).not.toMatch(/mc-wrap-anywhere/);

    vi.spyOn(window, "matchMedia").mockImplementation((query: string) => ({
      matches: query === "(max-width: 1179px)",
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }) as unknown as MediaQueryList);

    const api = new MockApi();
    const view = renderProviders(api, <AppShell />);
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    await waitFor(() => {
      expect(
        document
          .querySelector('aside[aria-label="Primary navigation"]')
          ?.getAttribute("data-state"),
      ).toBe("rail");
    });
    expect(document.querySelector(".mc-shell")).toBeTruthy();
    expect(document.querySelector(".mc-view-content")).toBeTruthy();
    view.unmount();

    // The Links table wrapper carries the horizontal-scroll class.
    renderProviders(api, <LinksTab runId={fixtureRunIds.primary} />);
    const table = await screen.findByRole("table", { name: "Internal links" });
    expect(table.closest(".mc-table-scroll")).toBeTruthy();
  });

  it("reopens an auto-collapsed rail when leaving narrow widths but preserves a manual collapse", async () => {
    let narrow = false;
    const listeners = new Set<(event: MediaQueryListEvent) => void>();
    vi.spyOn(window, "matchMedia").mockImplementation((query: string) => {
      return {
        get matches() {
          return query === "(max-width: 1179px)" ? narrow : false;
        },
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn((type: string, listener: EventListener) => {
          if (type === "change") {
            listeners.add(listener as unknown as (event: MediaQueryListEvent) => void);
          }
        }),
        removeEventListener: vi.fn((type: string, listener: EventListener) => {
          if (type === "change") {
            listeners.delete(listener as unknown as (event: MediaQueryListEvent) => void);
          }
        }),
        dispatchEvent: vi.fn(),
      } as unknown as MediaQueryList;
    });
    const setNarrow = (next: boolean) => {
      narrow = next;
      act(() => {
        for (const listener of [...listeners]) {
          listener({
            matches: next,
            media: "(max-width: 1179px)",
          } as MediaQueryListEvent);
        }
      });
    };

    const api = new MockApi();
    renderProviders(api, <AppShell />);
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    const aside = () =>
      document.querySelector('aside[aria-label="Primary navigation"]');
    await waitFor(() => {
      expect(aside()?.getAttribute("data-state")).toBe("open");
    });

    setNarrow(true);
    await waitFor(() => {
      expect(aside()?.getAttribute("data-state")).toBe("rail");
    });
    setNarrow(false);
    await waitFor(() => {
      expect(aside()?.getAttribute("data-state")).toBe("open");
    });

    // A user-initiated collapse before narrowing is preserved across the
    // breakpoint instead of being undone by the media listener.
    fireEvent.click(
      screen.getAllByRole("button", { name: "Collapse sidebar" })[0],
    );
    await waitFor(() => {
      expect(aside()?.getAttribute("data-state")).toBe("rail");
    });
    setNarrow(true);
    setNarrow(false);
    expect(aside()?.getAttribute("data-state")).toBe("rail");
  });
});
