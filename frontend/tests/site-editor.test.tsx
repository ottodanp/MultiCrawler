import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { SiteEditor } from "@/features/sites/SiteEditor";
import { fixtureSiteDocs } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import { routeToHash } from "@/lib/routing/hash-route";

function changeField(label: string, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

function renderNewSite(api: MockApi, navigate = vi.fn()) {
  render(
    <Providers api={api}>
      <SiteEditor siteId={null} navigate={navigate} />
    </Providers>,
  );
  return { navigate };
}

async function renderAppAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

describe("SiteEditor", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("shows contract defaults for a new site", async () => {
    const api = new MockApi();
    renderNewSite(api);

    expect(await screen.findByRole("heading", { level: 1, name: "New site" })).toBeTruthy();
    expect((screen.getByLabelText("Site name") as HTMLInputElement).value).toBe("");
    expect((screen.getByLabelText("Root URL") as HTMLInputElement).value).toBe("");
    expect(
      (screen.getByLabelText("Per-site concurrency") as HTMLInputElement).value,
    ).toBe("4");
    expect(
      (screen.getByLabelText("Request delay (ms)") as HTMLInputElement).value,
    ).toBe("0");
    expect(
      (screen.getByLabelText("Maximum depth") as HTMLInputElement).value,
    ).toBe("5");
    expect(
      (screen.getByLabelText("Maximum pages") as HTMLInputElement).value,
    ).toBe("10000");
    expect(
      (screen.getByLabelText("URL include patterns") as HTMLTextAreaElement).value,
    ).toBe("");
    expect(
      (screen.getByLabelText("URL exclude patterns") as HTMLTextAreaElement).value,
    ).toBe("");
    expect(
      screen.queryByText(/crawls the registrable domain and all subdomains; the root host cannot be excluded/),
    ).toBeNull();
  });

  it("displays backend field errors next to the matching field without losing user input", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite").mockRejectedValueOnce({
      code: "validation_error",
      message: "Root URL was rejected by the backend",
      field: "root_url",
    });
    renderNewSite(api);

    changeField("Site name", "Backend Error Site");
    changeField("Root URL", "https://backend.example.test/path");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(
      await screen.findByText("Root URL was rejected by the backend"),
    ).toBeTruthy();
    expect(saveSpy).toHaveBeenCalledTimes(1);
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      site_id: null,
      name: "Backend Error Site",
      root_url: "https://backend.example.test/path",
      per_site_concurrency: 4,
      request_delay_ms: 0,
      max_depth: 5,
      max_pages: 10000,
      url_include_patterns: [],
      url_exclude_patterns: [],
    });
    expect((screen.getByLabelText("Root URL") as HTMLInputElement).value).toBe(
      "https://backend.example.test/path",
    );
    expect((screen.getByLabelText("Site name") as HTMLInputElement).value).toBe(
      "Backend Error Site",
    );
  });

  it("rejects invalid URL, concurrency, delay, depth, and page values with specific messages", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    renderNewSite(api);

    changeField("Site name", "Validation Site");
    changeField("Root URL", "not a url");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Enter a valid http or https URL.")).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();

    changeField("Root URL", "ftp://example.test/");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Root URL must use http or https.")).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();

    changeField("Root URL", "https://valid.example.test/");

    changeField("Per-site concurrency", "0");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText("Per-site concurrency must be between 1 and 32."),
    ).toBeTruthy();

    changeField("Per-site concurrency", "33");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText("Per-site concurrency must be between 1 and 32."),
    ).toBeTruthy();

    changeField("Per-site concurrency", "4");
    changeField("Request delay (ms)", "-1");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText("Request delay must be between 0 and 60,000 ms."),
    ).toBeTruthy();

    changeField("Request delay (ms)", "0");
    changeField("Maximum depth", "51");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText("Maximum depth must be between 0 and 50."),
    ).toBeTruthy();

    changeField("Maximum depth", "0");
    changeField("Maximum pages", "1000001");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText("Maximum pages must be between 0 and 1,000,000."),
    ).toBeTruthy();
    expect(screen.getByText("0 means unlimited depth.")).toBeTruthy();

    changeField("Maximum pages", "0");
    expect(screen.getByText("0 means unlimited pages.")).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();
  });

  it("saves a valid site, shows the scope sentence, and lists the site", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    await renderAppAt(api, "#/sites/new");

    expect(await screen.findByRole("heading", { level: 1, name: "New site" })).toBeTruthy();
    changeField("Site name", "Scope Test Site");
    changeField("Root URL", "https://docs.example.test/start");
    changeField("URL exclude patterns", "/private/\n/secret/");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(
      await screen.findByText(
        /crawls the registrable domain and all subdomains; the root host cannot be excluded\./,
      ),
    ).toBeTruthy();
    expect(saveSpy).toHaveBeenCalledTimes(1);
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      name: "Scope Test Site",
      root_url: "https://docs.example.test/start",
      url_exclude_patterns: ["/private/", "/secret/"],
      respect_robots_txt: false,
      js_mode: "auto",
      save_raw_responses: false,
      mirror_site: false,
      browser_fallback_enabled: true,
      pattern_set_ids: [],
    });
    await waitFor(() => {
      expect(window.location.hash).toMatch(/^#\/sites\//);
    });

    fireEvent.click(screen.getByRole("button", { name: "Sites" }));
    const heading = await screen.findByRole("heading", { level: 1, name: "Sites" });
    const view = heading.closest("main") ?? document.body;
    expect(await within(view).findByText("Scope Test Site")).toBeTruthy();
  });

  it("asks for confirmation before deleting a site and keeps the row when the backend rejects", async () => {
    const api = new MockApi();
    const deleteSpy = vi
      .spyOn(api, "deleteSite")
      .mockRejectedValueOnce({
        code: "site_in_use",
        message: "Site cannot be deleted while a non-terminal run uses it",
        field: "site_id",
      });
    await renderAppAt(api, "#/sites");

    expect(
      await screen.findByRole("heading", { level: 1, name: "Sites" }),
    ).toBeTruthy();
    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();

    const deleteButtons = screen.getAllByRole("button", { name: "Delete" });
    fireEvent.click(deleteButtons[0]!);

    expect(
      await screen.findByRole("heading", { name: "Delete site" }),
    ).toBeTruthy();
    expect(
      screen.getByText(new RegExp(`Delete "${fixtureSiteDocs.name}"`)),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Delete site" })).toBeNull();
    });
    expect(deleteSpy).not.toHaveBeenCalled();
    expect(screen.getByText(fixtureSiteDocs.name)).toBeTruthy();

    fireEvent.click(screen.getAllByRole("button", { name: "Delete" })[0]!);
    fireEvent.click(await screen.findByRole("button", { name: "Delete site" }));

    expect(
      await screen.findByText(
        "Site cannot be deleted while a non-terminal run uses it",
      ),
    ).toBeTruthy();
    expect(deleteSpy).toHaveBeenCalledWith(fixtureSiteDocs.site_id);
    expect(screen.getByText(fixtureSiteDocs.name)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Delete site" })).toBeTruthy();
  });

  it("deletes a saved site only after confirmation", async () => {
    const api = new MockApi();
    const deleteSpy = vi.spyOn(api, "deleteSite");
    await renderAppAt(api, "#/sites");

    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();
    fireEvent.click(screen.getAllByRole("button", { name: "Delete" })[0]!);
    fireEvent.click(await screen.findByRole("button", { name: "Delete site" }));

    await waitFor(() => {
      expect(screen.queryByText(fixtureSiteDocs.name)).toBeNull();
    });
    expect(deleteSpy).toHaveBeenCalledTimes(1);
    expect(deleteSpy).toHaveBeenCalledWith(fixtureSiteDocs.site_id);
    expect(screen.queryByRole("button", { name: "Delete site" })).toBeNull();
  });

  it("keeps the scope sentence and saved values after saving a new site standalone", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    const navigate = vi.fn();
    renderNewSite(api, navigate);

    changeField("Site name", "Standalone Site");
    changeField("Root URL", "https://standalone.example.test/");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(
      await screen.findByText(
        /crawls the registrable domain and all subdomains; the root host cannot be excluded\./,
      ),
    ).toBeTruthy();
    expect(screen.getByText("Site saved.")).toBeTruthy();
    expect(saveSpy).toHaveBeenCalledTimes(1);
    const saved = await saveSpy.mock.results[0]?.value;
    expect(navigate).toHaveBeenCalledWith({
      view: "site",
      siteId: saved.site_id,
    });
    expect((screen.getByLabelText("Site name") as HTMLInputElement).value).toBe(
      "Standalone Site",
    );
  });

  it("preserves hidden site settings when editing a saved site", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    window.history.replaceState(
      null,
      "",
      routeToHash({ view: "site", siteId: fixtureSiteDocs.site_id }),
    );
    render(
      <Providers api={api}>
        <SiteEditor siteId={fixtureSiteDocs.site_id} navigate={vi.fn()} />
      </Providers>,
    );

    const depth = await screen.findByLabelText("Maximum depth");
    await waitFor(() => {
      expect((depth as HTMLInputElement).value).toBe("5");
    });
    changeField("Maximum depth", "8");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      site_id: fixtureSiteDocs.site_id,
      max_depth: 8,
      url_exclude_patterns: ["/private/"],
      js_mode: "auto",
      respect_robots_txt: false,
      pattern_set_ids: fixtureSiteDocs.pattern_set_ids,
    });
    expect(
      await screen.findByText(
        /crawls the registrable domain and all subdomains; the root host cannot be excluded\./,
      ),
    ).toBeTruthy();
  });
});
