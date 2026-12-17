import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { verificationHostHandle } from "@/features/verification/VerificationQueue";
import {
  fixtureAppSettings,
  fixturePatternSetIds,
  fixturePendingVerification,
  fixtureRunIds,
  fixtureSiteDocs,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";

function renderApp(api: MockApi) {
  window.history.replaceState(null, "", "/");
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

describe("automation handles (stable DOM ids)", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("renders shell, dashboard, batch composer, site form, pattern form, settings, history, and active-run handles", async () => {
    const api = new MockApi();
    renderApp(api);
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });

    for (const navId of [
      "mc-nav-dashboard",
      "mc-nav-active",
      "mc-nav-sites",
      "mc-nav-patterns",
      "mc-nav-history",
      "mc-nav-settings",
    ]) {
      expect(document.getElementById(navId), navId).toBeTruthy();
    }
    expect(document.getElementById("mc-verification-alert")).toBeTruthy();
    expect(document.getElementById("mc-active-runs-status")).toBeTruthy();
    expect(
      document.getElementById("mc-dashboard-downloaded-value")?.textContent,
    ).toBe("0 B");
    expect(
      document
        .getElementById("mc-dashboard-downloaded-tile")
        ?.getAttribute("aria-label"),
    ).toBe("Downloaded this session: 0 B");
    expect(document.getElementById("mc-batch-start")).toBeTruthy();
    expect(
      document.getElementById(`mc-batch-site-${fixtureSiteDocs.site_id}`),
    ).toBeTruthy();
    expect(document.getElementById("batch-global-concurrency")).toBeTruthy();

    // Sites list + site editor controls.
    fireEvent.click(document.getElementById("mc-nav-sites")!);
    await screen.findByRole("heading", { level: 1, name: "Sites" });
    expect(document.getElementById("mc-site-new")).toBeTruthy();
    expect(
      document.getElementById(`mc-site-edit-${fixtureSiteDocs.site_id}`),
    ).toBeTruthy();
    expect(
      document.getElementById(`mc-site-delete-${fixtureSiteDocs.site_id}`),
    ).toBeTruthy();
    fireEvent.click(
      document.getElementById(`mc-site-edit-${fixtureSiteDocs.site_id}`)!,
    );
    await screen.findByRole("heading", { level: 1, name: "Edit site" });
    expect(document.getElementById("mc-site-save")).toBeTruthy();
    expect(document.getElementById("mc-site-start-run")).toBeTruthy();
    expect(document.getElementById("mc-site-back")).toBeTruthy();
    expect(document.getElementById("site-name")).toBeTruthy();
    expect(document.getElementById("site-root_url")).toBeTruthy();
    expect(document.getElementById("site-max_pages")).toBeTruthy();
    await waitFor(() => {
      expect(
        document.getElementById(
          `mc-pattern-select-${fixturePatternSetIds.sensitive}`,
        ),
      ).toBeTruthy();
    });

    // Pattern set list + editor row handles.
    fireEvent.click(document.getElementById("mc-nav-patterns")!);
    await screen.findByRole("heading", { level: 1, name: "Pattern Sets" });
    await waitFor(() => {
      expect(document.getElementById("mc-pattern-new")).toBeTruthy();
    });
    fireEvent.click(document.getElementById("mc-pattern-new")!);
    expect(
      await screen.findByRole("heading", { level: 2, name: "New pattern set" }),
    ).toBeTruthy();
    expect(document.getElementById("mc-pattern-name")).toBeTruthy();
    expect(document.getElementById("mc-pattern-add")).toBeTruthy();
    expect(document.getElementById("mc-pattern-save")).toBeTruthy();
    expect(document.getElementById("mc-pattern-cancel")).toBeTruthy();
    expect(document.getElementById("mc-pattern-text-0")?.tagName).toBe("INPUT");
    expect(document.getElementById("mc-pattern-kind-0")).toBeTruthy();
    expect(
      document
        .getElementById("mc-pattern-case-0")
        ?.querySelector('[role="switch"]'),
    ).toBeTruthy();
    expect(document.getElementById("mc-pattern-remove-0")).toBeTruthy();
    expect(document.getElementById("pattern-set-name")).toBeTruthy();
    expect(document.querySelector('[id^="pattern-text-"]')).toBeTruthy();

    // Settings controls.
    fireEvent.click(document.getElementById("mc-nav-settings")!);
    await screen.findByRole("heading", { level: 1, name: "Settings" });
    expect(document.getElementById("mc-settings-save")).toBeTruthy();
    expect(document.getElementById("settings-global-concurrency")).toBeTruthy();
    const outputRoot = document.getElementById(
      "mc-settings-output-root",
    ) as HTMLInputElement | null;
    expect(outputRoot).toBeTruthy();
    await waitFor(() => {
      expect(outputRoot?.value).toBe(fixtureAppSettings.output_root);
    });

    // History chart action + filters.
    fireEvent.click(document.getElementById("mc-nav-history")!);
    await screen.findByRole("heading", { level: 1, name: "History" });
    await screen.findByRole("table", { name: "Run history" });
    expect(document.getElementById("history-state-filter")).toBeTruthy();
    expect(document.getElementById("history-host-filter")).toBeTruthy();
    expect(
      document.getElementById(
        `mc-history-chart-${fixtureRunIds.primary}`,
      ),
    ).toBeTruthy();

    // Active runs row/open handles.
    fireEvent.click(document.getElementById("mc-nav-active")!);
    await screen.findByRole("heading", { level: 1, name: "Active runs" });
    const activeTable = await screen.findByRole("table", {
      name: "Active runs",
    });
    expect(
      document.getElementById(`mc-active-run-${fixtureRunIds.primary}`),
    ).toBeTruthy();
    expect(
      document.getElementById(
        `mc-active-run-open-${fixtureRunIds.primary}`,
      ),
    ).toBeTruthy();
    expect(within(activeTable).getByText("Example Documentation")).toBeTruthy();
  });

  it("renders run-tab and links/findings/files/log handles", async () => {
    const api = new MockApi();
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/links`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );
    await screen.findByRole("table", { name: "Internal links" });
    // Once UI Tabs owns tab ids (aria-controls wiring) and exposes
    // data-value="<tab>" on each tab button instead.
    expect(document.querySelector('[role="tab"][data-value="chart"]')).toBeTruthy();
    expect(document.getElementById("mc-links-table")).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "findings" }));
    await screen.findByRole("table", { name: "Findings" });
    expect(document.getElementById("mc-findings-table")).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "files" }));
    await screen.findByRole("table", { name: "Files in run folder" });
    expect(document.getElementById("mc-files-table")).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "log" }));
    await screen.findByRole("log", { name: "Run log" });
    expect(document.getElementById("mc-log-panel")).toBeTruthy();
  });

  it("renders sanitized verification action handles for a pending host", async () => {
    expect(verificationHostHandle("login.example.test")).toBe(
      "login-example-test",
    );
    const api = new MockApi();
    api.setPendingVerification(
      fixtureRunIds.primary,
      fixturePendingVerification,
    );
    renderApp(api);
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    fireEvent.click(document.getElementById("mc-verification-alert")!);
    const dialog = await screen.findByRole("dialog");
    const handle = verificationHostHandle(fixturePendingVerification.host);
    for (const action of ["open", "finished", "skip", "pause", "cancel"]) {
      expect(
        document.getElementById(`mc-verification-${action}-${handle}`),
        action,
      ).toBeTruthy();
    }
    const row = within(dialog).getByRole("group", {
      name: /Pending verification for/,
    });
    expect(row.getAttribute("data-host")).toBe(fixturePendingVerification.host);
    expect(row.getAttribute("data-run-id")).toBe(fixtureRunIds.primary);
  });
});
