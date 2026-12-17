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
import { Providers } from "@/components/providers";
import {
  FALLBACK_DISABLED_COPY,
  VERIFICATION_PAUSED_COPY,
} from "@/features/runs/VerificationBanner";
import {
  VERIFICATION_OUTCOME_META,
  VERIFICATION_WINDOW_COPY,
} from "@/features/verification/VerificationQueue";
import {
  fixtureAppSettings,
  fixturePendingVerification,
  fixtureRunIds,
  fixtureRunSummary,
  fixtureSiteDocs,
  fixtureSiteInput,
  fixtureSubdomainBlog,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type {
  PendingVerification,
  RunProgressEvent,
  RunSummary,
  VerificationReason,
} from "@/lib/ipc/types";
import { useAppStore } from "@/lib/store/app-store";

function renderAppAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

function counterValue(label: string): string {
  const labelNode = screen.getByText(label);
  const tile = labelNode.parentElement;
  if (!tile) {
    throw new Error(`No tile for ${label}`);
  }
  return tile.textContent ?? "";
}

const defaultPending: PendingVerification = {
  host: "login.example.test",
  origin: "https://login.example.test",
  attempt: 1,
  reason: "challenge",
};

function alertButton(pendingCount: number): HTMLElement {
  return screen.getByRole("button", {
    name: `Verification: ${pendingCount} pending`,
  });
}

async function openQueueFromAlert(): Promise<HTMLElement> {
  const alert = screen.getByRole("button", { name: /Verification: \d+ pending/ });
  fireEvent.click(alert);
  return screen.findByRole("dialog");
}

function runVerificationRegion(): HTMLElement {
  const region = document.querySelector(
    '[aria-label="Run verification status"]',
  );
  if (!(region instanceof HTMLElement)) {
    throw new Error("Run verification status region is not rendered");
  }
  return region;
}

describe("Verification UI", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("adds a queue row and run banner from verification_required without opening the browser", async () => {
    const api = new MockApi();
    const beginSpy = vi.spyOn(api, "beginVerification");
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(await screen.findByText("Example Documentation")).toBeTruthy();

    act(() => {
      api.emit({
        type: "verification_required",
        run_id: fixtureRunIds.primary,
        seq: 20,
        host: defaultPending.host,
        origin: defaultPending.origin,
        attempt: defaultPending.attempt,
        reason: defaultPending.reason,
      });
    });

    expect(
      await screen.findByRole("button", {
        name: "Verification: 1 pending",
      }),
    ).toBeTruthy();
    const banner = runVerificationRegion();
    expect(
      within(banner).getByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    expect(
      within(banner).getByText(/Attempt 1 · Reason: challenge/),
    ).toBeTruthy();
    expect(beginSpy).not.toHaveBeenCalled();

    const dialog = await openQueueFromAlert();
    expect(within(dialog).getByText("Host: login.example.test")).toBeTruthy();
    expect(
      within(dialog).getByText("Origin: https://login.example.test"),
    ).toBeTruthy();
    expect(within(dialog).getByText("Attempt 1")).toBeTruthy();
    expect(within(dialog).getByText("Reason: challenge")).toBeTruthy();
    expect(
      within(dialog).getAllByText(new RegExp(VERIFICATION_WINDOW_COPY.slice(0, 40)))
        .length,
    ).toBeGreaterThan(0);
    expect(beginSpy).not.toHaveBeenCalled();
  });

  it("rebuilds the queue from getRun.pending_verification on remount, opens from Settings, traps focus, and restores focus to the alert", async () => {
    const api = new MockApi();
    const pending: PendingVerification = {
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 2,
      reason: "login",
    };
    api.setPendingVerification(fixtureRunIds.primary, pending);
    const first = renderAppAt(api, "#/settings");

    const alert = (await screen.findByRole("button", {
      name: "Verification: 1 pending",
    })) as HTMLButtonElement;
    expect(
      (await screen.findByLabelText("Output root") as HTMLInputElement).value,
    ).toBe(fixtureAppSettings.output_root);

    // The alert persists across routes.
    fireEvent.click(screen.getByRole("button", { name: "Sites" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Sites" }),
    ).toBeTruthy();
    expect(alertButton(1)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeTruthy();

    fireEvent.click(alertButton(1));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Verification queue")).toBeTruthy();
    expect(within(dialog).getByText("Host: login.example.test")).toBeTruthy();
    expect(within(dialog).getByText("Attempt 2")).toBeTruthy();
    expect(within(dialog).getByText("Reason: login")).toBeTruthy();
    expect(dialog.contains(document.activeElement)).toBe(true);

    const dialogButtons = within(dialog).getAllByRole("button");
    const firstButton = dialogButtons[0];
    const lastButton = dialogButtons[dialogButtons.length - 1];
    expect(firstButton).toBeTruthy();
    expect(lastButton).toBeTruthy();
    lastButton!.focus();
    fireEvent.keyDown(lastButton!, { key: "Tab" });
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).not.toBe(lastButton);
    firstButton!.focus();
    fireEvent.keyDown(firstButton!, { key: "Tab", shiftKey: true });
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).not.toBe(firstButton);

    fireEvent.keyDown(document.activeElement ?? document.body, {
      key: "Escape",
    });
    await waitFor(
      () => {
        expect(screen.queryByRole("dialog")).toBeNull();
      },
      { timeout: 1000 },
    );
    await waitFor(() => {
      expect(document.activeElement).toBe(alert);
    });

    // A reload/remount rebuilds the same queue row and banner from the
    // authoritative getRun/listRuns pending_verification records.
    first.unmount();
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    expect(alertButton(1)).toBeTruthy();
    const banner = runVerificationRegion();
    expect(within(banner).getByText(/Attempt 2 · Reason: login/)).toBeTruthy();
    const reopened = await openQueueFromAlert();
    expect(within(reopened).getByText("Attempt 2")).toBeTruthy();
  });

  it("calls beginVerification once on Open, shows waiting state, keeps I've finished enabled, and calls completeVerification", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    const beginSpy = vi.spyOn(api, "beginVerification");
    const completeSpy = vi.spyOn(api, "completeVerification");
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();

    const openButton = within(dialog).getByRole("button", {
      name: "Open browser and verify",
    });
    fireEvent.click(openButton);
    expect(await within(dialog).findByText(/Waiting for you to finish/)).toBeTruthy();
    expect(beginSpy).toHaveBeenCalledTimes(1);
    expect(beginSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    const finished = within(dialog).getByRole("button", {
      name: "I've finished",
    }) as HTMLButtonElement;
    expect(finished.disabled).toBe(false);
    expect(
      (within(dialog).getByRole("button", {
        name: "Open browser and verify",
      }) as HTMLButtonElement).disabled,
    ).toBe(true);
    fireEvent.click(openButton);
    expect(beginSpy).toHaveBeenCalledTimes(1);

    fireEvent.click(finished);
    await waitFor(() => {
      expect(completeSpy).toHaveBeenCalledTimes(1);
      expect(completeSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    });
  });

  it("disables queue actions while a verification command is pending", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    let resolveComplete!: (value: null) => void;
    const completeSpy = vi
      .spyOn(api, "completeVerification")
      .mockReturnValueOnce(
        new Promise<null>((resolve) => {
          resolveComplete = resolve;
        }),
      );
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();
    const finished = within(dialog).getByRole("button", {
      name: "I've finished",
    }) as HTMLButtonElement;
    fireEvent.click(finished);
    await waitFor(() => {
      expect(finished.disabled).toBe(true);
    });
    for (const name of [
      "Open browser and verify",
      "I've finished",
      "Skip this host",
      "Pause",
      "Cancel run",
    ]) {
      expect(
        (within(dialog).getByRole("button", { name }) as HTMLButtonElement)
          .disabled,
      ).toBe(true);
    }
    fireEvent.click(finished);
    expect(completeSpy).toHaveBeenCalledTimes(1);
    await act(async () => {
      resolveComplete(null);
    });
  });

  it("calls skipVerification on Skip this host", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    const skipSpy = vi.spyOn(api, "skipVerification");
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();
    fireEvent.click(within(dialog).getByRole("button", { name: "Skip this host" }));
    await waitFor(() => {
      expect(skipSpy).toHaveBeenCalledTimes(1);
      expect(skipSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    });
  });

  it("calls cancelRun only after confirmation from the queue", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    const cancelSpy = vi.spyOn(api, "cancelRun");
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel run" }));
    const confirm = await screen.findByRole("button", {
      name: "Confirm cancel",
    });
    expect(cancelSpy).not.toHaveBeenCalled();
    fireEvent.click(confirm);
    await waitFor(() => {
      expect(cancelSpy).toHaveBeenCalledTimes(1);
      expect(cancelSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    });
    expect(
      await screen.findByRole("button", { name: "Verification: 0 pending" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(within(dialog).queryByText(/Host: login\.example\.test/)).toBeNull();
    });
  });

  it.each([
    ["resumed", false],
    ["browser_only", false],
    ["blocked", false],
    ["skipped", false],
    ["failed", true],
  ] as const)(
    "handles verification_resolved outcome %s",
    async (outcome, keepsPending) => {
      const api = new MockApi();
      api.setPendingVerification(fixtureRunIds.primary, defaultPending);
      const beginSpy = vi.spyOn(api, "beginVerification");
      renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
      expect(
        await screen.findByText("Verification pending: login.example.test"),
      ).toBeTruthy();
      const dialog = await openQueueFromAlert();
      fireEvent.click(
        within(dialog).getByRole("button", { name: "Open browser and verify" }),
      );
      expect(await within(dialog).findByText(/Waiting for you to finish/)).toBeTruthy();
      expect(beginSpy).toHaveBeenCalledTimes(1);

      const meta = VERIFICATION_OUTCOME_META[outcome];
      act(() => {
        api.emitVerificationResolved(
          fixtureRunIds.primary,
          outcome,
          defaultPending.host,
          50,
        );
      });

      if (keepsPending) {
        expect(
          await within(dialog).findByText(meta.title),
        ).toBeTruthy();
        await waitFor(() => {
          expect(
            within(dialog).queryByText(/Waiting for you to finish/),
          ).toBeNull();
        });
        expect(within(dialog).getByText(meta.description)).toBeTruthy();
        expect(within(dialog).getByText("Attempt 1")).toBeTruthy();
        expect(within(dialog).getByText("Reason: challenge")).toBeTruthy();
        for (const name of [
          "Open browser and verify",
          "I've finished",
          "Skip this host",
          "Pause",
          "Cancel run",
        ]) {
          expect(
            (within(dialog).getByRole("button", { name }) as HTMLButtonElement)
              .disabled,
          ).toBe(false);
        }
        expect(
          await screen.findByRole("button", {
            name: "Verification: 1 pending",
          }),
        ).toBeTruthy();
        const banner = runVerificationRegion();
        expect(within(banner).getByText(meta.title)).toBeTruthy();
        expect(within(banner).getByText(/attempt 1/)).toBeTruthy();
      } else {
        expect(
          await screen.findByRole("button", {
            name: "Verification: 0 pending",
          }),
        ).toBeTruthy();
        await waitFor(() => {
          expect(
            within(dialog).queryByText(/Host: login\.example\.test/),
          ).toBeNull();
        });
        expect(
          within(dialog).queryByText(/Waiting for you to finish/),
        ).toBeNull();
        const banner = runVerificationRegion();
        expect(within(banner).getByText(meta.title)).toBeTruthy();
        expect(within(banner).getByText(meta.description)).toBeTruthy();
      }
    },
  );

  it("keeps the pending badge and attempt count when pausing while awaiting verification", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    const pauseSpy = vi.spyOn(api, "pauseRun");
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Open browser and verify" }),
    );
    expect(await within(dialog).findByText(/Waiting for you to finish/)).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Pause" }));
    await waitFor(() => {
      expect(pauseSpy).toHaveBeenCalledTimes(1);
      expect(pauseSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    });

    expect(
      await screen.findByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(within(dialog).queryByText(/Waiting for you to finish/)).toBeNull();
    });
    expect(within(dialog).getByText("Host: login.example.test")).toBeTruthy();
    expect(within(dialog).getByText("Attempt 1")).toBeTruthy();
    expect(
      within(dialog).getByText(/Run paused while verification is pending/),
    ).toBeTruthy();
    for (const name of [
      "Open browser and verify",
      "I've finished",
      "Skip this host",
      "Pause",
    ]) {
      expect(
        (within(dialog).getByRole("button", { name }) as HTMLButtonElement)
          .disabled,
      ).toBe(true);
    }
    expect(
      (within(dialog).getByRole("button", { name: "Cancel run" }) as HTMLButtonElement)
        .disabled,
    ).toBe(false);

    const stored = await api.getRun(fixtureRunIds.primary);
    expect(stored.state).toBe("paused");
    expect(stored.pause_reason).toBe("user");
    expect(stored.pending_verification).toEqual(defaultPending);

    expect(screen.getAllByText("Paused").length).toBeGreaterThan(0);
    expect(await screen.findByText("Paused by you")).toBeTruthy();
    expect(
      await screen.findByText(VERIFICATION_PAUSED_COPY),
    ).toBeTruthy();
  });

  it("explains challenged URLs skipped as blocked_challenge when browser fallback is disabled and never queues a row", async () => {
    const api = new MockApi();
    const site = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      name: "No Fallback Site",
      root_url: "https://nofallback.test/",
      browser_fallback_enabled: false,
    });
    const started = await api.startRun({ site_id: site.site_id });
    const runId = started.run.run_id;
    const beginSpy = vi.spyOn(api, "beginVerification");
    renderAppAt(api, `#/runs/${runId}/overview`);
    expect(
      await screen.findByText("No Fallback Site"),
    ).toBeTruthy();
    expect(await screen.findByText(FALLBACK_DISABLED_COPY)).toBeTruthy();
    expect(FALLBACK_DISABLED_COPY).toMatch(/blocked_challenge/);
    expect(FALLBACK_DISABLED_COPY).toMatch(/completed_with_errors/);
    expect(FALLBACK_DISABLED_COPY).toMatch(/browser fallback is disabled/i);

    act(() => {
      api.emit({
        type: "run_progress",
        run_id: runId,
        seq: 1,
        state: "running",
        queued: 0,
        in_flight: 0,
        done: 1,
        failed: 0,
        skipped: 2,
        excluded: 0,
        pages_per_second: null,
        active_hosts: 1,
      });
      api.emit({
        type: "run_finished",
        run_id: runId,
        seq: 2,
        state: "completed_with_errors",
        output_dir: started.run.output_dir,
        progress: {
          queued: 0,
          in_flight: 0,
          done: 1,
          failed: 0,
          skipped: 2,
          excluded: 0,
          pages_per_second: null,
          active_hosts: 1,
          in_flight_requests: 0,
          downloaded_bytes: 0,
          uploaded_bytes: 0,
        },
      });
    });
    expect(await screen.findByText("Completed with errors")).toBeTruthy();
    expect(screen.getByText(FALLBACK_DISABLED_COPY)).toBeTruthy();
    expect(alertButton(0)).toBeTruthy();

    const dialog = await openQueueFromAlert();
    expect(
      within(dialog).getByText("No runs are waiting for verification."),
    ).toBeTruthy();
    expect(
      within(dialog).queryByRole("button", { name: "Open browser and verify" }),
    ).toBeNull();
    expect(beginSpy).not.toHaveBeenCalled();

    await expect(api.beginVerification(runId)).rejects.toMatchObject({
      code: "invalid_state",
      message: "Browser fallback is disabled for this site",
    });
  });

  it("keeps batch siblings interactive and showing progress while one run awaits verification", async () => {
    const api = new MockApi();
    const siblingSite = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      name: "Sibling Site",
      root_url: "https://sibling.test/",
    });
    const batch = await api.startBatch({
      site_ids: [fixtureSiteDocs.site_id, siblingSite.site_id],
    });
    const pendingRun = batch.runs[0] as RunSummary;
    const siblingRun = batch.runs[1] as RunSummary;
    const progressEvent = (
      seq: number,
      done: number,
    ): RunProgressEvent => ({
      type: "run_progress",
      run_id: siblingRun.run_id,
      seq,
      state: "running",
      queued: 1,
      in_flight: 1,
      done,
      failed: 0,
      skipped: 0,
      excluded: 0,
      pages_per_second: 2.5,
      active_hosts: 1,
    });

    renderAppAt(api, `#/runs/${siblingRun.run_id}/overview`);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(await screen.findByText("Sibling Site")).toBeTruthy();

    act(() => {
      api.emitVerificationRequired(
        pendingRun.run_id,
        {
          host: "login.example.test",
          origin: "https://login.example.test",
          attempt: 1,
          reason: "challenge",
        },
        1,
      );
    });
    expect(
      await screen.findByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();

    act(() => {
      api.emit(progressEvent(2, 7));
    });
    await waitFor(() => {
      expect(counterValue("Done")).toContain("7");
    });
    const cancelButton = screen.getByRole("button", {
      name: "Cancel run",
    }) as HTMLButtonElement;
    expect(cancelButton.disabled).toBe(false);

    act(() => {
      api.emit(progressEvent(3, 11));
    });
    await waitFor(() => {
      expect(counterValue("Done")).toContain("11");
    });
    expect(
      screen.getByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();

    const dialog = await openQueueFromAlert();
    expect(
      within(dialog).getByRole("group", {
        name: "Pending verification for Example Documentation",
      }),
    ).toBeTruthy();
    expect(
      within(dialog).queryByRole("group", {
        name: "Pending verification for Sibling Site",
      }),
    ).toBeNull();
  });

  it("clears the excluded host queue row and banner while leaving sibling pending verification intact", async () => {
    const api = new MockApi();
    const excludedPending: PendingVerification = {
      host: fixtureSubdomainBlog.host,
      origin: `https://${fixtureSubdomainBlog.host}`,
      attempt: 2,
      reason: "login",
    };
    api.emitVerificationRequired(fixtureRunIds.primary, excludedPending, 20);
    const otherSite = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      name: "Other Pending Site",
      root_url: "https://other.test/",
    });
    const otherRun = await api.startRun({ site_id: otherSite.site_id });
    const otherPending: PendingVerification = {
      host: "other.test",
      origin: "https://other.test",
      attempt: 1,
      reason: "challenge",
    };
    api.emitVerificationRequired(otherRun.run.run_id, otherPending, 1);
    const excludeSpy = vi.spyOn(api, "excludeSubdomain");

    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/subdomains`);
    const activeTable = await screen.findByRole("table", {
      name: "Active subdomains",
    });
    expect(
      await screen.findByRole("button", { name: "Verification: 2 pending" }),
    ).toBeTruthy();
    expect(
      await screen.findByText(
        `Verification pending: ${fixtureSubdomainBlog.host}`,
      ),
    ).toBeTruthy();
    expect(
      within(runVerificationRegion()).getByText(/Attempt 2 · Reason: login/),
    ).toBeTruthy();

    const blogRow = within(activeTable)
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    fireEvent.click(within(blogRow!).getByRole("button", { name: "Exclude" }));
    const excludeDialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(excludeDialog).getByRole("button", { name: "Confirm exclude" }),
    );

    await waitFor(() => {
      expect(excludeSpy).toHaveBeenCalledTimes(1);
      expect(excludeSpy).toHaveBeenCalledWith(
        fixtureRunIds.primary,
        fixtureSubdomainBlog.host,
      );
    });
    expect(
      await screen.findByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(
        screen.queryByText(
          `Verification pending: ${fixtureSubdomainBlog.host}`,
        ),
      ).toBeNull();
    });
    expect(
      document.querySelector('[aria-label="Run verification status"]'),
    ).toBeNull();

    const dialog = await openQueueFromAlert();
    expect(
      within(dialog).queryByText(`Host: ${fixtureSubdomainBlog.host}`),
    ).toBeNull();
    expect(within(dialog).getByText("Host: other.test")).toBeTruthy();
    expect(within(dialog).getByText("Attempt 1")).toBeTruthy();
  });

  it("renders hostile host, reason, and error payloads as literal text", async () => {
    const api = new MockApi();
    const hostileHost =
      '<img src=x onerror="window.__multicrawler_xss=1"><script>window.__multicrawler_xss=2</script>';
    const hostileReason =
      '<script>window.__multicrawler_xss=3</script>' as VerificationReason;
    api.emitVerificationRequired(
      fixtureRunIds.primary,
      {
        host: hostileHost,
        origin: `https://${hostileHost}/`,
        attempt: 1,
        reason: hostileReason,
      },
      30,
    );
    vi.spyOn(api, "beginVerification").mockRejectedValueOnce({
      code: "invalid_state",
      message:
        '<img src=x onerror="window.__multicrawler_xss=4"> browser failed',
      field: "run_id",
    });
    const view = renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText(`Verification pending: ${hostileHost}`),
    ).toBeTruthy();
    const banner = runVerificationRegion();
    expect(banner.textContent).toContain(hostileHost);
    expect(banner.querySelector("img")).toBeNull();
    expect(banner.querySelector("script")).toBeNull();

    const dialog = await openQueueFromAlert();
    expect(within(dialog).getByText(`Host: ${hostileHost}`)).toBeTruthy();
    expect(within(dialog).getByText(`Reason: ${hostileReason}`)).toBeTruthy();
    expect(dialog.querySelector("img")).toBeNull();
    expect(dialog.querySelector("script")).toBeNull();
    expect(dialog.querySelector("[onerror]")).toBeNull();

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Open browser and verify" }),
    );
    expect(
      await within(dialog).findByText(
        '<img src=x onerror="window.__multicrawler_xss=4"> browser failed',
      ),
    ).toBeTruthy();
    expect(dialog.querySelector("img")).toBeNull();
    expect(dialog.querySelector("[onerror]")).toBeNull();
    expect(view.container.querySelector("img")).toBeNull();
    expect(view.container.querySelector("script")).toBeNull();
    const globalWindow = window as unknown as Record<string, unknown>;
    expect(globalWindow.__multicrawler_xss).toBeUndefined();
  });

  it("rebuilds the queue when only getRun reports pending_verification", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRuns").mockResolvedValue({
      items: [fixtureRunSummary],
      next_cursor: null,
    });
    vi.spyOn(api, "getRun").mockResolvedValue({
      ...structuredClone(fixtureRunSummary),
      state: "awaiting_verification",
      pending_verification: {
        host: "login.example.test",
        origin: "https://login.example.test",
        attempt: 2,
        reason: "login",
      },
    });
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);

    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    expect(
      await screen.findByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();
    expect(within(dialog).getByText("Attempt 2")).toBeTruthy();
    expect(within(dialog).getByText("Reason: login")).toBeTruthy();
  });

  it("shows the pending banner for fixture attempts and reasons", async () => {
    const api = new MockApi();
    api.setPendingVerification(
      fixtureRunIds.primary,
      fixturePendingVerification,
    );
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    const banner = await screen.findByLabelText("Run verification status");
    expect(
      within(banner).getByText(
        `Verification pending: ${fixturePendingVerification.host}`,
      ),
    ).toBeTruthy();
    expect(within(banner).getByText(/Attempt 1 · Reason: challenge/)).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();
  });

  it("keeps a failed outcome that arrives before beginVerification resolves", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    let resolveBegin!: (value: null) => void;
    vi.spyOn(api, "beginVerification").mockImplementationOnce(
      () =>
        new Promise<null>((resolve) => {
          resolveBegin = resolve;
        }),
    );
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Open browser and verify" }),
    );
    expect(await within(dialog).findByText(/Waiting for you to finish/)).toBeTruthy();

    act(() => {
      api.emit({
        type: "verification_resolved",
        run_id: fixtureRunIds.primary,
        seq: 50,
        host: defaultPending.host,
        outcome: "failed",
      });
    });
    expect(
      await within(dialog).findByText(VERIFICATION_OUTCOME_META.failed.title),
    ).toBeTruthy();
    expect(
      within(dialog).queryByText(/Waiting for you to finish/),
    ).toBeNull();

    await act(async () => {
      resolveBegin(null);
    });
    await waitFor(() => {
      expect(
        within(dialog).queryByText(/Waiting for you to finish/),
      ).toBeNull();
      expect(
        (within(dialog).getByRole("button", {
          name: "Open browser and verify",
        }) as HTMLButtonElement).disabled,
      ).toBe(false);
    });
    expect(
      within(dialog).getByText(VERIFICATION_OUTCOME_META.failed.description),
    ).toBeTruthy();
  });

  it("clears waiting and re-enables Open when completeVerification rejects", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    vi.spyOn(api, "completeVerification").mockRejectedValueOnce({
      code: "invalid_state",
      message: "complete verification failed",
      field: "run_id",
    });
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    const dialog = await openQueueFromAlert();
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Open browser and verify" }),
    );
    expect(await within(dialog).findByText(/Waiting for you to finish/)).toBeTruthy();
    fireEvent.click(
      within(dialog).getByRole("button", { name: "I've finished" }),
    );
    expect(await within(dialog).findByText("complete verification failed")).toBeTruthy();
    await waitFor(() => {
      expect(
        within(dialog).queryByText(/Waiting for you to finish/),
      ).toBeNull();
    });
    expect(
      (within(dialog).getByRole("button", {
        name: "Open browser and verify",
      }) as HTMLButtonElement).disabled,
    ).toBe(false);
  });

  it("clears a stale failed banner when an authoritative snapshot drops or changes the pending host", async () => {
    const api = new MockApi();
    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    let capturedStore: ReturnType<typeof useAppStore> | undefined;
    function CaptureStore() {
      capturedStore = useAppStore();
      return null;
    }
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/overview`,
    );
    render(
      <Providers api={api}>
        <AppShell />
        <CaptureStore />
      </Providers>,
    );
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();
    act(() => {
      api.emit({
        type: "verification_resolved",
        run_id: fixtureRunIds.primary,
        seq: 50,
        host: defaultPending.host,
        outcome: "failed",
      });
    });
    expect(
      await screen.findByText(VERIFICATION_OUTCOME_META.failed.title),
    ).toBeTruthy();

    api.setPendingVerification(fixtureRunIds.primary, null);
    const clearedSnapshot = await api.getRun(fixtureRunIds.primary);
    act(() => {
      capturedStore?.dispatch({
        type: "run_snapshot_loaded",
        run: clearedSnapshot,
      });
    });
    await waitFor(() => {
      expect(
        screen.queryByText(VERIFICATION_OUTCOME_META.failed.title),
      ).toBeNull();
      expect(screen.queryByLabelText("Run verification status")).toBeNull();
    });

    api.setPendingVerification(fixtureRunIds.primary, defaultPending);
    const pendingSnapshot = await api.getRun(fixtureRunIds.primary);
    act(() => {
      capturedStore?.dispatch({
        type: "run_snapshot_loaded",
        run: pendingSnapshot,
      });
    });
    act(() => {
      api.emit({
        type: "verification_resolved",
        run_id: fixtureRunIds.primary,
        seq: 60,
        host: defaultPending.host,
        outcome: "failed",
      });
    });
    expect(
      await screen.findByText(VERIFICATION_OUTCOME_META.failed.title),
    ).toBeTruthy();

    const otherPending: PendingVerification = {
      host: "other.example.test",
      origin: "https://other.example.test",
      attempt: 1,
      reason: "login",
    };
    api.setPendingVerification(fixtureRunIds.primary, otherPending);
    const otherSnapshot = await api.getRun(fixtureRunIds.primary);
    act(() => {
      capturedStore?.dispatch({
        type: "run_snapshot_loaded",
        run: otherSnapshot,
      });
    });
    await waitFor(() => {
      expect(
        screen.queryByText(VERIFICATION_OUTCOME_META.failed.title),
      ).toBeNull();
      expect(
        screen.getByText(`Verification pending: ${otherPending.host}`),
      ).toBeTruthy();
    });
  });

  it.each([
    ["I've finished", "resumed"],
    ["Skip this host", "skipped"],
  ] as const)(
    "surfaces the MockApi %s verification outcome and resyncs the run snapshot",
    async (buttonLabel, outcome) => {
      const api = new MockApi();
      api.setPendingVerification(fixtureRunIds.primary, defaultPending);
      renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
      expect(
        await screen.findByText("Verification pending: login.example.test"),
      ).toBeTruthy();
      const dialog = await openQueueFromAlert();
      fireEvent.click(
        within(dialog).getByRole("button", { name: buttonLabel }),
      );
      const meta = VERIFICATION_OUTCOME_META[outcome];
      await waitFor(() => {
        expect(
          screen.queryByText("Verification pending: login.example.test"),
        ).toBeNull();
      });
      expect(
        await within(runVerificationRegion()).findByText(meta.title),
      ).toBeTruthy();
      expect(
        screen.getByRole("button", { name: "Verification: 0 pending" }),
      ).toBeTruthy();
      const stored = await api.getRun(fixtureRunIds.primary);
      expect(stored.pending_verification).toBeNull();
      expect(stored.state).toBe("running");
    },
  );

  it("ignores a stale RunDetail getRun response that resolves after verification_required", async () => {
    const api = new MockApi();
    const originalGetRun = api.getRun.bind(api);
    let resolveInitialGetRun!: (run: RunSummary) => void;
    let initialGetRun = true;
    vi.spyOn(api, "getRun").mockImplementation((runId) => {
      if (initialGetRun) {
        initialGetRun = false;
        return new Promise<RunSummary>((resolve) => {
          resolveInitialGetRun = resolve;
        });
      }
      return originalGetRun(runId);
    });
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/overview`);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(initialGetRun).toBe(false);
    });

    act(() => {
      api.emit({
        type: "verification_required",
        run_id: fixtureRunIds.primary,
        seq: 20,
        host: defaultPending.host,
        origin: defaultPending.origin,
        attempt: defaultPending.attempt,
        reason: defaultPending.reason,
      });
    });
    expect(
      await screen.findByText("Verification pending: login.example.test"),
    ).toBeTruthy();

    await act(async () => {
      resolveInitialGetRun({
        ...structuredClone(fixtureRunSummary),
        state: "running",
        pending_verification: null,
      });
    });
    expect(
      screen.queryByText("Verification pending: login.example.test"),
    ).not.toBeNull();
    expect(
      screen.getByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();
  });
});
