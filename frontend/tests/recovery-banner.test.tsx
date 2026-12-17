import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { MockApi } from "@/lib/ipc/mock-api";
import type { RunSummary } from "@/lib/ipc/types";

function renderAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

describe("Recovery banner", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("appears on cold-start Dashboard, never auto-resumes, and confirms resume once", async () => {
    const api = new MockApi();
    const interrupted = api.seedInterruptedRun();
    const resumeSpy = vi.spyOn(api, "resumeRun");
    renderAt(api, "#/");

    expect(
      await screen.findByRole("heading", { level: 1, name: "Dashboard" }),
    ).toBeTruthy();
    const region = await screen.findByRole("region", {
      name: "Interrupted run recovery",
    });
    expect(within(region).getByText(/Recovery needed: 1 interrupted run/)).toBeTruthy();
    expect(
      within(region).getByRole("button", { name: "Resume" }),
    ).toBeTruthy();
    expect(
      within(region).getByRole("button", { name: "View partial results" }),
    ).toBeTruthy();
    expect(
      within(region).getByRole("button", { name: "Cancel" }),
    ).toBeTruthy();
    expect(window.location.hash).toBe("#/");
    expect(resumeSpy).not.toHaveBeenCalled();

    fireEvent.click(within(region).getByRole("button", { name: "Resume" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Resume interrupted run")).toBeTruthy();
    expect(resumeSpy).not.toHaveBeenCalled();
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm resume" }),
    );
    await waitFor(() => {
      expect(resumeSpy).toHaveBeenCalledTimes(1);
    });
    expect(resumeSpy).toHaveBeenCalledWith(interrupted.run_id);
    await waitFor(() => {
      expect(
        screen.queryByRole("region", { name: "Interrupted run recovery" }),
      ).toBeNull();
    });
    expect((await api.getRun(interrupted.run_id)).state).toBe("running");
  });

  it("stays visible on other routes and supports multiple interrupted runs with View partial results", async () => {
    const api = new MockApi();
    const first = api.seedInterruptedRun({
      run_id: "run-interrupted-1",
      site_name: "First Interrupted",
      root_url: "https://first.test/",
      registrable_domain: "first.test",
      output_dir: "C:\\Runs\\first-interrupted",
    });
    const second = api.seedInterruptedRun({
      run_id: "run-interrupted-2",
      site_name: "Second Interrupted",
      root_url: "https://second.test/",
      registrable_domain: "second.test",
      output_dir: "C:\\Runs\\second-interrupted",
    });
    const resumeSpy = vi.spyOn(api, "resumeRun");
    renderAt(api, "#/settings");
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeTruthy();
    const region = await screen.findByRole("region", {
      name: "Interrupted run recovery",
    });
    expect(within(region).getByText(/Recovery needed: 2 interrupted runs/)).toBeTruthy();
    const firstGroup = within(region).getByRole("group", {
      name: `Interrupted run ${first.site_name}`,
    });
    const secondGroup = within(region).getByRole("group", {
      name: `Interrupted run ${second.site_name}`,
    });
    expect(firstGroup).toBeTruthy();
    expect(secondGroup).toBeTruthy();
    expect(resumeSpy).not.toHaveBeenCalled();

    fireEvent.click(
      within(firstGroup).getByRole("button", { name: "View partial results" }),
    );
    await waitFor(() => {
      expect(window.location.hash).toBe(
        `#/runs/${first.run_id}/overview`,
      );
    });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("region", { name: "Interrupted run recovery" }),
    ).toBeTruthy();
    expect(resumeSpy).not.toHaveBeenCalled();

    const secondGroupAgain = await screen.findByRole("group", {
      name: `Interrupted run ${second.site_name}`,
    });
    fireEvent.click(
      within(secondGroupAgain).getByRole("button", { name: "Resume" }),
    );
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm resume" }),
    );
    await waitFor(() => {
      expect(resumeSpy).toHaveBeenCalledTimes(1);
    });
    expect(resumeSpy).toHaveBeenCalledWith(second.run_id);
    await waitFor(() => {
      expect(
        screen.queryByRole("group", {
          name: `Interrupted run ${second.site_name}`,
        }),
      ).toBeNull();
    });
    expect(
      screen.getByRole("group", {
        name: `Interrupted run ${first.site_name}`,
      }),
    ).toBeTruthy();
  });

  it("cancels interrupted runs after confirmation and removes them from the banner", async () => {
    const api = new MockApi();
    const interrupted = api.seedInterruptedRun();
    const cancelSpy = vi.spyOn(api, "cancelRun");
    renderAt(api, "#/");
    const region = await screen.findByRole("region", {
      name: "Interrupted run recovery",
    });
    fireEvent.click(within(region).getByRole("button", { name: "Cancel" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain("partial results are kept");
    expect(dialog.textContent).toContain("cannot be resumed");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm cancel" }),
    );
    await waitFor(() => {
      expect(cancelSpy).toHaveBeenCalledTimes(1);
    });
    expect(cancelSpy).toHaveBeenCalledWith(interrupted.run_id);
    await waitFor(() => {
      expect(
        screen.queryByRole("region", { name: "Interrupted run recovery" }),
      ).toBeNull();
    });
  });

  it("disables confirm while resume is pending and guards against double submission", async () => {
    const api = new MockApi();
    const interrupted = api.seedInterruptedRun();
    let resolveResume!: (run: RunSummary) => void;
    const resumeSpy = vi
      .spyOn(api, "resumeRun")
      .mockImplementationOnce(
        () =>
          new Promise<RunSummary>((resolve) => {
            resolveResume = resolve;
          }),
      );
    renderAt(api, "#/");
    const region = await screen.findByRole("region", {
      name: "Interrupted run recovery",
    });
    fireEvent.click(within(region).getByRole("button", { name: "Resume" }));
    const dialog = await screen.findByRole("dialog");
    const confirm = within(dialog).getByRole("button", {
      name: "Confirm resume",
    }) as HTMLButtonElement;
    fireEvent.click(confirm);
    await waitFor(() => {
      expect(confirm.disabled).toBe(true);
    });
    fireEvent.click(confirm);
    expect(resumeSpy).toHaveBeenCalledTimes(1);
    expect(resumeSpy).toHaveBeenCalledWith(interrupted.run_id);
    await act(async () => {
      resolveResume({
        ...interrupted,
        state: "running",
        pause_reason: null,
      });
    });
    await waitFor(() => {
      expect(
        screen.queryByRole("region", { name: "Interrupted run recovery" }),
      ).toBeNull();
    });
  });

  it("shows a cancel failure inline and keeps the interrupted run in the banner", async () => {
    const api = new MockApi();
    api.seedInterruptedRun();
    vi.spyOn(api, "cancelRun").mockRejectedValueOnce({
      code: "storage_error",
      message: "cancel could not finalize results",
      field: "run_id",
    });
    renderAt(api, "#/");
    const region = await screen.findByRole("region", {
      name: "Interrupted run recovery",
    });
    fireEvent.click(within(region).getByRole("button", { name: "Cancel" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm cancel" }),
    );
    expect(
      await screen.findByText("Recovery action failed"),
    ).toBeTruthy();
    expect(
      await screen.findByText("cancel could not finalize results"),
    ).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(
      screen.getByRole("region", { name: "Interrupted run recovery" }),
    ).toBeTruthy();
  });

  it("keeps the resume dialog open with the backend error when resume fails", async () => {
    const api = new MockApi();
    api.seedInterruptedRun();
    vi.spyOn(api, "resumeRun").mockRejectedValueOnce({
      code: "invalid_state",
      message: "resume rejected by backend",
      field: "run_id",
    });
    renderAt(api, "#/");
    const region = await screen.findByRole("region", {
      name: "Interrupted run recovery",
    });
    fireEvent.click(within(region).getByRole("button", { name: "Resume" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm resume" }),
    );
    expect(
      await within(dialog).findByText("resume rejected by backend"),
    ).toBeTruthy();
    expect(screen.getByRole("dialog")).toBeTruthy();
    expect(
      screen.getByRole("region", { name: "Interrupted run recovery" }),
    ).toBeTruthy();
  });
});
