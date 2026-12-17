import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { SiteEditor } from "@/features/sites/SiteEditor";
import {
  BOTH_OUTPUTS_NOTE,
  MIRROR_SITE_COPY,
  SAVE_RAW_COPY,
} from "@/features/sites/OutputSettingsSection";
import {
  JS_MODE_HELP,
  JS_MODE_OPTIONS,
} from "@/features/sites/RenderingSettingsSection";
import { MockApi } from "@/lib/ipc/mock-api";

function renderNewSite(api: MockApi, navigate = vi.fn()) {
  render(
    <Providers api={api}>
      <SiteEditor siteId={null} navigate={navigate} />
    </Providers>,
  );
  return { navigate };
}

describe("Output and rendering settings", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("shows outputs off and js_mode auto by default with all help copy and three rendering options", async () => {
    const api = new MockApi();
    renderNewSite(api);

    const raw = await screen.findByRole("switch", {
      name: /Save raw responses/i,
    });
    const mirror = screen.getByRole("switch", { name: /Mirror site/i });
    expect(raw.getAttribute("aria-checked")).toBe("false");
    expect(mirror.getAttribute("aria-checked")).toBe("false");
    expect(screen.getByText(SAVE_RAW_COPY)).toBeTruthy();
    expect(screen.getByText(/without headers/)).toBeTruthy();
    expect(screen.getByText(MIRROR_SITE_COPY)).toBeTruthy();
    expect(screen.getByText(/without rewriting links/)).toBeTruthy();
    expect(screen.queryByText(BOTH_OUTPUTS_NOTE)).toBeNull();

    const group = screen.getByRole("radiogroup", {
      name: "JavaScript rendering mode",
    });
    const auto = within(group).getByRole("radio", { name: /Auto/ });
    const never = within(group).getByRole("radio", { name: /Never/ });
    const always = within(group).getByRole("radio", { name: /Always/ });
    expect(auto.getAttribute("aria-checked")).toBe("true");
    expect(never.getAttribute("aria-checked")).toBe("false");
    expect(always.getAttribute("aria-checked")).toBe("false");
    for (const option of JS_MODE_OPTIONS) {
      expect(screen.getByText(option.description)).toBeTruthy();
    }
    expect(screen.getByText(JS_MODE_HELP)).toBeTruthy();
    expect(screen.getByText(/outside the registrable domain/)).toBeTruthy();
  });

  it("saves output toggles independently and the chosen js_mode", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    renderNewSite(api);

    const raw = await screen.findByRole("switch", {
      name: /Save raw responses/i,
    });
    const mirror = screen.getByRole("switch", { name: /Mirror site/i });
    const group = screen.getByRole("radiogroup", {
      name: "JavaScript rendering mode",
    });
    const never = within(group).getByRole("radio", { name: /Never/ });

    fireEvent.click(mirror);
    await waitFor(() => {
      expect(mirror.getAttribute("aria-checked")).toBe("true");
    });
    expect(raw.getAttribute("aria-checked")).toBe("false");
    fireEvent.click(never);
    await waitFor(() => {
      expect(never.getAttribute("aria-checked")).toBe("true");
    });

    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Mirror only site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://mirror.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      save_raw_responses: false,
      mirror_site: true,
      js_mode: "never",
    });
  });

  it("shows the duplicate-storage note when both outputs are on and saves both with js_mode always", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    renderNewSite(api);

    const raw = await screen.findByRole("switch", {
      name: /Save raw responses/i,
    });
    const mirror = screen.getByRole("switch", { name: /Mirror site/i });
    fireEvent.click(raw);
    await waitFor(() => {
      expect(raw.getAttribute("aria-checked")).toBe("true");
    });
    expect(screen.queryByText(BOTH_OUTPUTS_NOTE)).toBeNull();
    fireEvent.click(mirror);
    await waitFor(() => {
      expect(mirror.getAttribute("aria-checked")).toBe("true");
    });
    expect(await screen.findByText("Duplicate storage")).toBeTruthy();
    expect(screen.getByText(BOTH_OUTPUTS_NOTE)).toBeTruthy();

    const group = screen.getByRole("radiogroup", {
      name: "JavaScript rendering mode",
    });
    const always = within(group).getByRole("radio", { name: /Always/ });
    fireEvent.click(always);
    await waitFor(() => {
      expect(always.getAttribute("aria-checked")).toBe("true");
    });

    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Both outputs site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://both.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      save_raw_responses: true,
      mirror_site: true,
      js_mode: "always",
    });
  });

  it("surfaces a backend field error on the rendering section without losing values", async () => {
    const api = new MockApi();
    vi.spyOn(api, "saveSite").mockRejectedValueOnce({
      code: "validation_error",
      message: "js_mode was rejected by the backend",
      field: "js_mode",
    });
    renderNewSite(api);

    await screen.findByRole("switch", { name: /Save raw responses/i });
    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Error site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://error.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(
      await screen.findByText("js_mode was rejected by the backend"),
    ).toBeTruthy();
    expect((screen.getByLabelText("Site name") as HTMLInputElement).value).toBe(
      "Error site",
    );
  });

  it("carries output toggles and js_mode into a started run's configuration snapshot", async () => {
    const api = new MockApi();
    window.history.replaceState(null, "", "#/sites/new");
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    const raw = await screen.findByRole("switch", {
      name: /Save raw responses/i,
    });
    fireEvent.click(raw);
    fireEvent.click(screen.getByRole("switch", { name: /Mirror site/i }));
    const group = screen.getByRole("radiogroup", {
      name: "JavaScript rendering mode",
    });
    fireEvent.click(within(group).getByRole("radio", { name: /Always/ }));
    await waitFor(() => {
      expect(
        within(group).getByRole("radio", { name: /Always/ }).getAttribute(
          "aria-checked",
        ),
      ).toBe("true");
    });

    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Snapshot outputs site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://snapshot-outputs.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText(
        /crawls the registrable domain and all subdomains; the root host cannot be excluded/,
      ),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Start run" }));

    await waitFor(
      () => {
        expect(window.location.hash).toMatch(/^#\/runs\/[^/]+\/overview$/);
      },
      { timeout: 2000 },
    );
    expect(await screen.findByText("Configuration snapshot")).toBeTruthy();
    expect(screen.getByText("always")).toBeTruthy();
    expect(
      screen.getByText("Save raw responses").parentElement?.textContent,
    ).toContain("Yes");
    expect(
      screen.getByText("Mirror site").parentElement?.textContent,
    ).toContain("Yes");
  });
});
