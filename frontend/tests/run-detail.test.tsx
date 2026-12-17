import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { fixtureRunIds } from "@/lib/ipc/fixtures";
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
});
