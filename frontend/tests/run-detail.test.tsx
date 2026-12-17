import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { fixtureLogEntries, fixtureLogEntry, fixtureRunIds } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";

describe("RunDetail integration", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("fetches the run snapshot once on embedded overview and does not mount hidden tabs", async () => {
    const api = new MockApi();
    const getRunSpy = vi.spyOn(api, "getRun");
    const getSubdomainsSpy = vi.spyOn(api, "listRunSubdomains");
    const listLinksSpy = vi.spyOn(api, "listRunLinks");
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/overview`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(await screen.findByText("Output folder")).toBeTruthy();
    await waitFor(() => {
      expect(getRunSpy).toHaveBeenCalledTimes(1);
    });
    expect(getSubdomainsSpy).not.toHaveBeenCalled();
    expect(listLinksSpy).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("tab", { name: "subdomains" }));
    await screen.findByRole("table", { name: "Active subdomains" });
    expect(getSubdomainsSpy).toHaveBeenCalledTimes(1);
    expect(getRunSpy).toHaveBeenCalledTimes(1);
  });

  it("retries a failed older log page without getting stuck on Loading log", async () => {
    const api = new MockApi();
    const original = api.listRunLogs.bind(api);
    const listSpy = vi
      .spyOn(api, "listRunLogs")
      .mockImplementationOnce((runId, query) => original(runId, query))
      .mockRejectedValueOnce({
        code: "transient_error",
        message: "older log page failed",
        field: null,
      })
      .mockResolvedValueOnce({
        items: [
          {
            ...fixtureLogEntry,
            seq: 99,
            message: "Recovered newest log line",
          },
        ],
        next_cursor: null,
      });
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/log`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    const log = await screen.findByRole("log", { name: "Run log" });
    expect(log.textContent).toContain(
      fixtureLogEntries[fixtureLogEntries.length - 1].message,
    );

    fireEvent.click(screen.getByRole("button", { name: "Load older" }));
    expect(await screen.findByText("older log page failed")).toBeTruthy();
    expect(listSpy).toHaveBeenNthCalledWith(2, fixtureRunIds.primary, {
      cursor: "logs:2",
    });

    fireEvent.click(screen.getByRole("button", { name: "Retry logs" }));
    expect(
      await screen.findByText("Recovered newest log line"),
    ).toBeTruthy();
    expect(screen.queryByText("Loading log…")).toBeNull();
    expect(screen.queryByText("older log page failed")).toBeNull();
    expect(listSpy).toHaveBeenCalledTimes(3);
    expect(listSpy).toHaveBeenNthCalledWith(3, fixtureRunIds.primary);
  });
});
