import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { GLOBAL_CONCURRENCY_COPY } from "@/features/batches/GlobalConcurrencyField";
import { fixtureAppSettings, fixtureSiteInput } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import { useAppStore } from "@/lib/store/app-store";

function BatchStoreProbe() {
  const { state } = useAppStore();
  return (
    <span data-testid="batch-store-probe">
      {`${state.settings?.global_concurrency ?? "none"}|${
        state.activeBatchId ?? "none"
      }|${Object.keys(state.batches).length}`}
    </span>
  );
}

function renderDashboard(api: MockApi) {
  window.history.replaceState(null, "", "#/");
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

async function saveSite(api: MockApi, name: string, rootUrl: string) {
  return api.saveSite({
    ...fixtureSiteInput,
    site_id: null,
    name,
    root_url: rootUrl,
  });
}

async function selectSite(name: string) {
  const checkbox = (await screen.findByRole("checkbox", {
    name,
  })) as HTMLInputElement;
  fireEvent.click(checkbox);
  return checkbox;
}

describe("Batch composer", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("disables Start with no selected sites and shows the read-only output root", async () => {
    const api = new MockApi();
    renderDashboard(api);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Dashboard" }),
    ).toBeTruthy();
    const start = (await screen.findByRole("button", {
      name: "Start batch",
    })) as HTMLButtonElement;
    expect(start.disabled).toBe(true);
    expect(
      await screen.findByText(fixtureAppSettings.output_root),
    ).toBeTruthy();
    expect(screen.getByText("Default output root")).toBeTruthy();
    expect(screen.getByText("No sites selected.")).toBeTruthy();
  });

  it("validates global concurrency 0, 129, and non-numeric input inline with app-wide copy", async () => {
    const api = new MockApi();
    await saveSite(api, "Alpha Site", "https://alpha.test/");
    renderDashboard(api);
    await selectSite("Alpha Site");
    const start = screen.getByRole("button", {
      name: "Start batch",
    }) as HTMLButtonElement;
    await waitFor(() => {
      expect(start.disabled).toBe(false);
    });
    expect(screen.getByText(GLOBAL_CONCURRENCY_COPY)).toBeTruthy();
    expect(GLOBAL_CONCURRENCY_COPY).toContain("1 and 128");
    expect(GLOBAL_CONCURRENCY_COPY).toMatch(/every active run/i);
    expect(GLOBAL_CONCURRENCY_COPY).toMatch(/in-flight requests finish/i);

    const input = screen.getByLabelText(
      "Global concurrency",
    ) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "0" } });
    expect(
      await screen.findByText("Global concurrency must be between 1 and 128."),
    ).toBeTruthy();
    expect(start.disabled).toBe(true);

    fireEvent.change(input, { target: { value: "129" } });
    expect(
      await screen.findByText("Global concurrency must be between 1 and 128."),
    ).toBeTruthy();
    expect(start.disabled).toBe(true);

    fireEvent.change(input, { target: { value: "many" } });
    expect(
      await screen.findByText("Global concurrency must be a whole number."),
    ).toBeTruthy();
    expect(start.disabled).toBe(true);

    fireEvent.change(input, { target: { value: "6" } });
    await waitFor(() => {
      expect(start.disabled).toBe(false);
    });
  });

  it("treats private-suffix hosts as distinct registrable domains", async () => {
    const api = new MockApi();
    const foo = await saveSite(api, "Foo Pages", "https://foo.github.io/");
    const bar = await saveSite(api, "Bar Pages", "https://bar.github.io/");
    expect(foo.registrable_domain).toBe("foo.github.io");
    expect(bar.registrable_domain).toBe("bar.github.io");
    renderDashboard(api);
    await selectSite("Foo Pages");
    await selectSite("Bar Pages");
    expect(
      screen.queryByText(/Duplicate registrable domain/i),
    ).toBeNull();
    const start = screen.getByRole("button", {
      name: "Start batch",
    }) as HTMLButtonElement;
    await waitFor(() => {
      expect(start.disabled).toBe(false);
    });
  });

  it("shows a duplicate-domain warning for selected sites sharing a registrable domain and blocks Start", async () => {
    const api = new MockApi();
    await saveSite(api, "Dup One", "https://one.dup.test/");
    await saveSite(api, "Dup Two", "https://two.dup.test/");
    renderDashboard(api);
    await selectSite("Dup One");
    await selectSite("Dup Two");
    expect(
      await screen.findByText("Duplicate registrable domain in batch: dup.test"),
    ).toBeTruthy();
    const start = screen.getByRole("button", {
      name: "Start batch",
    }) as HTMLButtonElement;
    expect(start.disabled).toBe(true);
  });

  it("shows an active-domain warning from listRuns for a selected site with a non-terminal run", async () => {
    const api = new MockApi();
    renderDashboard(api);
    await selectSite("Example Documentation");
    expect(
      await screen.findByText(
        "A non-terminal run is already active for example.test",
      ),
    ).toBeTruthy();
    expect(
      (screen.getByRole("button", { name: "Start batch" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
  });

  it("attaches backend preflight errors to rows and keeps the composer open", async () => {
    const api = new MockApi();
    await saveSite(api, "Alpha Site", "https://alpha.test/");
    await saveSite(api, "Beta Site", "https://beta.test/");
    vi.spyOn(api, "startBatch").mockRejectedValueOnce({
      code: "domain_in_use",
      message: "A non-terminal run already exists for alpha.test",
      field: "site_ids",
    });
    renderDashboard(api);
    const alpha = await selectSite("Alpha Site");
    const beta = await selectSite("Beta Site");
    fireEvent.click(screen.getByRole("button", { name: "Start batch" }));

    expect(
      await screen.findByText(
        "A non-terminal run already exists for alpha.test",
      ),
    ).toBeTruthy();
    expect(window.location.hash).toBe("#/");
    expect(
      await screen.findByRole("heading", { level: 1, name: "Dashboard" }),
    ).toBeTruthy();
    expect(alpha.checked).toBe(true);
    expect(beta.checked).toBe(true);
    await waitFor(() => {
      expect(
        (screen.getByRole("button", {
          name: "Start batch",
        }) as HTMLButtonElement).disabled,
      ).toBe(false);
    });
  });

  it("defaults global concurrency to the loaded app settings value", async () => {
    const api = new MockApi();
    await api.saveAppSettings({
      ...fixtureAppSettings,
      global_concurrency: 17,
    });
    renderDashboard(api);
    const input = (await screen.findByLabelText(
      "Global concurrency",
    )) as HTMLInputElement;
    await waitFor(() => {
      expect(input.value).toBe("17");
    });
  });

  it("attaches backend errors using domain boundaries and keeps generic preflight errors on the form without changing settings or active batch", async () => {
    const api = new MockApi();
    await api.saveAppSettings({
      ...fixtureAppSettings,
      global_concurrency: 9,
    });
    await saveSite(api, "A Site", "https://a.test/");
    await saveSite(api, "Beta Site", "https://beta.test/");
    const startSpy = vi.spyOn(api, "startBatch").mockRejectedValueOnce({
      code: "domain_in_use",
      message: "A non-terminal run already exists for beta.test",
      field: "site_ids",
    });
    render(
      <Providers api={api}>
        <AppShell />
        <BatchStoreProbe />
      </Providers>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("batch-store-probe").textContent).toMatch(
        /^9\|/,
      );
    });
    await selectSite("A Site");
    await selectSite("Beta Site");
    fireEvent.click(screen.getByRole("button", { name: "Start batch" }));
    const message = "A non-terminal run already exists for beta.test";
    const betaRow = screen.getByRole("group", { name: "Site Beta Site" });
    const aRow = screen.getByRole("group", { name: "Site A Site" });
    expect(await within(betaRow).findByText(message)).toBeTruthy();
    expect(within(aRow).queryByText(message)).toBeNull();
    expect(startSpy).toHaveBeenCalledTimes(1);

    const probeBefore = screen.getByTestId("batch-store-probe").textContent;
    // Reset the failed attempt with a generic site_ids preflight error.
    startSpy.mockRejectedValueOnce({
      code: "validation_error",
      message: "Batch preflight failed without a domain",
      field: "site_ids",
    });
    fireEvent.click(screen.getByRole("button", { name: "Start batch" }));
    const genericMessage = "Batch preflight failed without a domain";
    expect(await screen.findByText(genericMessage)).toBeTruthy();
    expect(within(betaRow).queryByText(genericMessage)).toBeNull();
    expect(within(aRow).queryByText(genericMessage)).toBeNull();
    expect(screen.getByTestId("batch-store-probe").textContent).toBe(
      probeBefore,
    );
    expect(screen.getByTestId("batch-store-probe").textContent).toMatch(
      /^9\|/,
    );
  });

  it("starts a valid batch with selected site_ids and global concurrency and navigates to the batch route", async () => {
    const api = new MockApi();
    const alpha = await saveSite(api, "Alpha Site", "https://alpha.test/");
    const beta = await saveSite(api, "Beta Site", "https://beta.test/");
    const startSpy = vi.spyOn(api, "startBatch");
    renderDashboard(api);
    await selectSite("Alpha Site");
    await selectSite("Beta Site");
    expect(await screen.findByText("Alpha Site · alpha.test")).toBeTruthy();
    expect(await screen.findByText("Beta Site · beta.test")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Global concurrency"), {
      target: { value: "6" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Start batch" }));

    await waitFor(() => {
      expect(startSpy).toHaveBeenCalledTimes(1);
    });
    expect(startSpy).toHaveBeenCalledWith({
      site_ids: [alpha.site_id, beta.site_id],
      global_concurrency: 6,
    });
    await waitFor(() => {
      expect(window.location.hash).toMatch(/^#\/batches\/[^/]+$/);
    });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Batch overview" }),
    ).toBeTruthy();
  });
});
