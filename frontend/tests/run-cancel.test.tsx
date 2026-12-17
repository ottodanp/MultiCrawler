import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { CancelRunDialog } from "@/features/runs/CancelRunDialog";
import {
  fixtureRunIds,
  fixtureRunSummary,
  fixtureSubdomainBlog,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { RunSummary } from "@/lib/ipc/types";

async function renderAppAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

describe("Cancel run flow", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("asks for confirmation, cancels without calling the API on Cancel, and disables controls after confirming", async () => {
    const api = new MockApi();
    const cancelSpy = vi.spyOn(api, "cancelRun");
    await renderAppAt(api, `#/runs/${fixtureRunIds.primary}/subdomains`);

    const activeTable = await screen.findByRole("table", {
      name: "Active subdomains",
    });
    const blogRow = within(activeTable)
      .getByText(fixtureSubdomainBlog.host)
      .closest("tr");
    expect(screen.getByText("Running")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Cancel run" }));
    let dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain("partial results are kept");
    expect(dialog.textContent).toContain("cannot be resumed");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(cancelSpy).not.toHaveBeenCalled();
    expect(screen.getByText("Running")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Cancel run" }));
    dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm cancel" }),
    );

    await waitFor(() => {
      expect(cancelSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByText("Cancelled")).toBeTruthy();
    });
    expect(cancelSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    await waitFor(() => {
      expect(
        (
          screen.getByRole("button", {
            name: "Cancel run",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
      expect(
        (
          within(blogRow!).getByRole("button", {
            name: "Exclude",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
    });
  });

  it("disables the confirm button while cancelRun is pending", async () => {
    const api = new MockApi();
    const cancelledRun: RunSummary = {
      ...structuredClone(fixtureRunSummary),
      state: "cancelled",
      pending_verification: null,
      finished_at: "2026-01-15T12:30:00.000Z",
    };
    let resolveCancel!: (run: RunSummary) => void;
    const deferred = new Promise<RunSummary>((resolve) => {
      resolveCancel = resolve;
    });
    const cancelSpy = vi
      .spyOn(api, "cancelRun")
      .mockReturnValueOnce(deferred);
    const onClose = vi.fn();
    render(
      <Providers api={api}>
        <CancelRunDialog
          runId={fixtureRunIds.primary}
          open
          onClose={onClose}
        />
      </Providers>,
    );

    const dialog = await screen.findByRole("dialog");
    const confirm = within(dialog).getByRole("button", {
      name: "Confirm cancel",
    }) as HTMLButtonElement;
    fireEvent.click(confirm);
    await waitFor(() => {
      expect(confirm.disabled).toBe(true);
    });
    fireEvent.click(confirm);
    expect(cancelSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveCancel(cancelledRun);
    });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows the backend message when a cancel is rejected", async () => {
    const api = new MockApi();
    vi.spyOn(api, "cancelRun").mockRejectedValueOnce({
      code: "invalid_state",
      message: "Run is already terminal",
      field: "run_id",
    });
    await renderAppAt(api, `#/runs/${fixtureRunIds.primary}/subdomains`);
    expect(
      await screen.findByRole("table", { name: "Active subdomains" }),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Cancel run" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm cancel" }),
    );

    expect(await screen.findByText("Run is already terminal")).toBeTruthy();
    expect(screen.getByText("Running")).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
  });

  it("disables Cancel run for a terminal run", async () => {
    const api = new MockApi();
    await renderAppAt(api, `#/runs/${fixtureRunIds.completed}/overview`);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(
        (
          screen.getByRole("button", {
            name: "Cancel run",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
    });
  });
});
