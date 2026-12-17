import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { RunOverview } from "@/features/runs/RunOverview";
import { SiteEditor } from "@/features/sites/SiteEditor";
import {
  ROBOTS_OFF_COPY,
  ROBOTS_ON_COPY,
} from "@/features/sites/CrawlSettingsSection";
import {
  fixtureRunConfigSnapshot,
  fixtureRunIds,
  fixtureSiteDocs,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";

function renderNewSite(api: MockApi, navigate = vi.fn()) {
  render(
    <Providers api={api}>
      <SiteEditor siteId={null} navigate={navigate} />
    </Providers>,
  );
  return { navigate };
}

describe("Crawl settings", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("shows robots.txt off by default with no-request copy, switches to compliant-mode copy, and saves the toggled value", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    renderNewSite(api);

    const robots = await screen.findByRole("switch", {
      name: /Respect robots\.txt/i,
    });
    expect(robots.getAttribute("aria-checked")).toBe("false");
    expect(screen.getByText(ROBOTS_OFF_COPY)).toBeTruthy();
    expect(screen.getByText(/Makes no robots\.txt request/i)).toBeTruthy();
    expect(screen.queryByText(/Crawl-delay/)).toBeNull();

    fireEvent.click(robots);
    await waitFor(() => {
      expect(robots.getAttribute("aria-checked")).toBe("true");
    });
    expect(screen.getByText(ROBOTS_ON_COPY)).toBeTruthy();
    expect(screen.getByText(/Honors robots\.txt disallow rules and Crawl-delay/)).toBeTruthy();
    expect(screen.queryByText(ROBOTS_OFF_COPY)).toBeNull();

    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Robots On Site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://robots.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      name: "Robots On Site",
      root_url: "https://robots.example.test/",
      respect_robots_txt: true,
    });
  });

  it("uses the backend-computed registrable domain in saved-site scope copy, including private suffixes", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listSites").mockResolvedValueOnce([
      {
        ...fixtureSiteDocs,
        root_url: "https://foo.github.io/docs/",
        registrable_domain: "foo.github.io",
        slug: "foo-github-io",
      },
    ]);
    render(
      <Providers api={api}>
        <SiteEditor siteId={fixtureSiteDocs.site_id} navigate={vi.fn()} />
      </Providers>,
    );

    expect(await screen.findByText("foo.github.io")).toBeTruthy();
    expect(
      screen.getByText(
        "crawls the registrable domain and all subdomains; the root host cannot be excluded.",
      ),
    ).toBeTruthy();
    expect(screen.getByText(/computed by the backend/i)).toBeTruthy();
  });

  it("shows Rust regex and exclude-wins helper copy for URL patterns", async () => {
    const api = new MockApi();
    renderNewSite(api);

    const includeHelp = await screen.findByText(
      /Exclude patterns win when both match/,
    );
    expect(includeHelp.textContent).toMatch(
      /Rust regexes tested against normalized URLs/,
    );
    const excludeHelp = screen.getByText(
      /Exclude wins over include when both match/,
    );
    expect(excludeHelp.textContent).toMatch(
      /Rust regexes tested against normalized URLs/,
    );
  });

  it("displays the saved robots choice in the snapshot summary and surfaces effective warnings", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getRunConfig").mockResolvedValueOnce({
      ...fixtureRunConfigSnapshot,
      registrable_domain: "foo.github.io",
      scope: "registrable_domain",
      respect_robots_txt: true,
    });
    render(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );

    expect(
      await screen.findByText("On (honors rules and Crawl-delay)"),
    ).toBeTruthy();
    expect(screen.getByText("Configuration snapshot")).toBeTruthy();
    expect(screen.getByText("Effective scope")).toBeTruthy();
    expect(
      screen.getByText(
        "foo.github.io: Registrable domain and all subdomains; the root host cannot be excluded.",
      ),
    ).toBeTruthy();
    expect(screen.getAllByText("Registrable domain and all subdomains").length).toBeGreaterThan(0);
    expect(screen.getByText("robots.txt is on")).toBeTruthy();
    expect(screen.getByText("URL patterns are active")).toBeTruthy();
    expect(screen.getByText("1 pattern set(s) active")).toBeTruthy();
    expect(screen.getByText("2 skipped or blocked URL(s)")).toBeTruthy();
    expect(screen.getByText(/robots\.txt skips/)).toBeTruthy();
    expect(screen.getByText(/challenge blocks/)).toBeTruthy();
    expect(screen.getByText("1 failed request(s)")).toBeTruthy();
  });

  it("renders host_exact scope with exact-host wording", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getRunConfig").mockResolvedValueOnce({
      ...fixtureRunConfigSnapshot,
      root_url: "http://localhost:8123/",
      registrable_domain: "localhost",
      scope: "host_exact",
    });
    render(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );

    expect(await screen.findByText("Exact host only")).toBeTruthy();
    expect(
      screen.getByText("localhost: Exact host only."),
    ).toBeTruthy();
    expect(screen.queryByText(/root host cannot be excluded/)).toBeNull();
  });

  it("saves robots on for a new site and shows it in the started run's snapshot summary", async () => {
    const api = new MockApi();
    window.history.replaceState(null, "", "#/sites/new");
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    const robots = await screen.findByRole("switch", {
      name: /Respect robots\.txt/i,
    });
    fireEvent.click(robots);
    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Snapshot Robots Site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://snapshot-robots.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText(/crawls the registrable domain and all subdomains; the root host cannot be excluded/),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Start run" }));

    await waitFor(
      () => {
        expect(window.location.hash).toMatch(/^#\/runs\/[^/]+\/overview$/);
      },
      { timeout: 2000 },
    );
    expect(
      await screen.findByText("On (honors rules and Crawl-delay)"),
    ).toBeTruthy();
  });
});
