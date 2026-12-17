import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { SiteEditor } from "@/features/sites/SiteEditor";
import { fixtureRunSummary, fixtureSiteDocs } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { StartRunResult } from "@/lib/ipc/types";
import { routeToHash } from "@/lib/routing/hash-route";

function changeField(label: string, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

describe("RunLauncher and site start flow", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("saves dirty edits before starting and navigates to the run overview", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    const startSpy = vi.spyOn(api, "startRun");
    const siteHash = routeToHash({
      view: "site",
      siteId: fixtureSiteDocs.site_id,
    });
    window.history.replaceState(null, "", siteHash);
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    const depthInput = await screen.findByLabelText("Maximum depth");
    await waitFor(() => {
      expect((depthInput as HTMLInputElement).value).toBe("5");
    });
    changeField("Maximum depth", "8");
    fireEvent.click(screen.getByRole("button", { name: "Start run" }));

    await waitFor(() => {
      expect(startSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy).toHaveBeenCalledTimes(1);
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      site_id: fixtureSiteDocs.site_id,
      max_depth: 8,
    });
    expect(startSpy).toHaveBeenCalledWith({ site_id: fixtureSiteDocs.site_id });
    const saveOrder = saveSpy.mock.invocationCallOrder[0];
    const startOrder = startSpy.mock.invocationCallOrder[0];
    expect(saveOrder).toBeLessThan(startOrder!);

    await waitFor(() => {
      expect(window.location.hash).toMatch(/^#\/runs\/[^/]+\/overview$/);
    });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
  });

  it("keeps the editor open with a field error and does not start when saving fails", async () => {
    const api = new MockApi();
    vi.spyOn(api, "saveSite").mockRejectedValueOnce({
      code: "validation_error",
      message: "Maximum depth rejected by the backend",
      field: "max_depth",
    });
    const startSpy = vi.spyOn(api, "startRun");
    const siteHash = routeToHash({
      view: "site",
      siteId: fixtureSiteDocs.site_id,
    });
    window.history.replaceState(null, "", siteHash);
    render(
      <Providers api={api}>
        <SiteEditor siteId={fixtureSiteDocs.site_id} navigate={vi.fn()} />
      </Providers>,
    );

    const depthInput = await screen.findByLabelText("Maximum depth");
    await waitFor(() => {
      expect((depthInput as HTMLInputElement).value).toBe("5");
    });
    changeField("Maximum depth", "9");
    fireEvent.click(screen.getByRole("button", { name: "Start run" }));

    expect(
      await screen.findByText("Maximum depth rejected by the backend"),
    ).toBeTruthy();
    expect(startSpy).not.toHaveBeenCalled();
    expect(window.location.hash).toBe(siteHash);
    expect((screen.getByLabelText("Maximum depth") as HTMLInputElement).value).toBe(
      "9",
    );
    expect(
      screen.getByRole("heading", { level: 1, name: "Edit site" }),
    ).toBeTruthy();
  });

  it("disables Start while pending and reports a start failure without navigating", async () => {
    const api = new MockApi();
    const navigate = vi.fn();
    let resolveStart!: (value: StartRunResult) => void;
    const deferred = new Promise<StartRunResult>((resolve) => {
      resolveStart = resolve;
    });
    vi.spyOn(api, "startRun").mockReturnValueOnce(deferred);

    const { unmount } = render(
      <Providers api={api}>
        <SiteEditor
          siteId={fixtureSiteDocs.site_id}
          navigate={navigate}
        />
      </Providers>,
    );
    const depthInput = await screen.findByLabelText("Maximum depth");
    await waitFor(() => {
      expect((depthInput as HTMLInputElement).value).toBe("5");
    });
    fireEvent.click(screen.getByRole("button", { name: "Start run" }));

    await waitFor(() => {
      const button = screen.getByRole("button", {
        name: "Start run",
      }) as HTMLButtonElement;
      expect(button.disabled).toBe(true);
    });

    const newRun = {
      ...structuredClone(fixtureRunSummary),
      run_id: "run-new",
      site_id: fixtureSiteDocs.site_id,
      state: "queued" as const,
    };
    await act(async () => {
      resolveStart({ batch_id: "batch-new", run: newRun });
    });
    await waitFor(() => {
      expect(navigate).toHaveBeenCalledWith({
        view: "run",
        runId: "run-new",
        tab: "overview",
      });
    });
    await waitFor(() => {
      const button = screen.getByRole("button", {
        name: "Start run",
      }) as HTMLButtonElement;
      expect(button.disabled).toBe(false);
    });
    unmount();

    const failingApi = new MockApi();
    const failingNavigate = vi.fn();
    vi.spyOn(failingApi, "startRun").mockRejectedValueOnce({
      code: "domain_in_use",
      message: "A non-terminal run already exists for example.test",
      field: "site_id",
    });
    const listBefore = await failingApi.listRuns();
    render(
      <Providers api={failingApi}>
        <SiteEditor
          siteId={fixtureSiteDocs.site_id}
          navigate={failingNavigate}
        />
      </Providers>,
    );
    const failingDepth = await screen.findByLabelText("Maximum depth");
    await waitFor(() => {
      expect((failingDepth as HTMLInputElement).value).toBe("5");
    });
    fireEvent.click(screen.getByRole("button", { name: "Start run" }));

    expect(
      await screen.findByText(
        "A non-terminal run already exists for example.test",
      ),
    ).toBeTruthy();
    expect(failingNavigate).not.toHaveBeenCalled();
    expect(
      screen.getByRole("heading", { level: 1, name: "Edit site" }),
    ).toBeTruthy();
    expect((await failingApi.listRuns()).items).toHaveLength(
      listBefore.items.length,
    );
    expect(
      (
        screen.getByRole("button", {
          name: "Start run",
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false);
  });

  it("saves a new site before starting a run", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    const startSpy = vi.spyOn(api, "startRun");
    const navigate = vi.fn();
    render(
      <Providers api={api}>
        <SiteEditor siteId={null} navigate={navigate} />
      </Providers>,
    );

    changeField("Site name", "Launcher Site");
    changeField("Root URL", "https://launcher.example.test/");
    fireEvent.click(screen.getByRole("button", { name: "Start run" }));

    await waitFor(() => {
      expect(navigate).toHaveBeenCalledWith(
        expect.objectContaining({
          view: "run",
          tab: "overview",
        }),
      );
    });
    expect(saveSpy).toHaveBeenCalledTimes(1);
    expect(startSpy).toHaveBeenCalledTimes(1);
    const savedSite = await saveSpy.mock.results[0]?.value;
    expect(savedSite).toMatchObject({
      name: "Launcher Site",
      root_url: "https://launcher.example.test/",
      registrable_domain: "example.test",
    });
    expect(startSpy).toHaveBeenCalledWith({ site_id: savedSite.site_id });
  });

  it("blocks starting until local validation passes", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    const startSpy = vi.spyOn(api, "startRun");
    render(
      <Providers api={api}>
        <SiteEditor siteId={null} navigate={vi.fn()} />
      </Providers>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Start run" }));
    expect(await screen.findByText("Site name is required.")).toBeTruthy();
    expect(screen.getByText("Root URL is required.")).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();
    expect(startSpy).not.toHaveBeenCalled();
  });
});
