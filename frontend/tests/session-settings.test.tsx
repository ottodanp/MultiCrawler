import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Providers } from "@/components/providers";
import {
  BROWSER_FALLBACK_OFF_COPY,
  BROWSER_FALLBACK_ON_COPY,
  BROWSER_FALLBACK_PROFILE_COPY,
} from "@/features/sessions/SessionSettingsSection";
import { COOKIE_UNSAVED_COPY } from "@/features/sessions/CookieImportField";
import { SiteEditor } from "@/features/sites/SiteEditor";
import { fixtureSiteDocs, fixtureSiteIds } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { SessionStatus } from "@/lib/ipc/types";

function renderNewSite(api: MockApi) {
  return render(
    <Providers api={api}>
      <SiteEditor siteId={null} navigate={vi.fn()} />
    </Providers>,
  );
}

function renderSavedSite(api: MockApi) {
  return render(
    <Providers api={api}>
      <SiteEditor siteId={fixtureSiteDocs.site_id} navigate={vi.fn()} />
    </Providers>,
  );
}

describe("Session settings", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("shows browser fallback on by default, explains profile and disabled behavior, and saves the toggle", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    renderNewSite(api);

    expect(
      await screen.findByRole("heading", { level: 2, name: "Session" }),
    ).toBeTruthy();
    const fallback = (await screen.findByRole("switch", {
      name: /Browser fallback/i,
    })) as HTMLInputElement;
    expect(fallback.getAttribute("aria-checked")).toBe("true");
    expect(screen.getByText(BROWSER_FALLBACK_PROFILE_COPY)).toBeTruthy();
    expect(BROWSER_FALLBACK_PROFILE_COPY).toMatch(/dedicated persistent browser profile/i);
    expect(BROWSER_FALLBACK_PROFILE_COPY).toMatch(
      /visible browser window opens only after you explicitly ask/i,
    );
    expect(BROWSER_FALLBACK_PROFILE_COPY).toMatch(/never opens automatically/i);
    expect(screen.getByText(BROWSER_FALLBACK_ON_COPY)).toBeTruthy();
    expect(screen.queryByText(BROWSER_FALLBACK_OFF_COPY)).toBeNull();

    expect(screen.getByText(COOKIE_UNSAVED_COPY)).toBeTruthy();
    expect(COOKIE_UNSAVED_COPY).toMatch(/cannot import a Cookie header until/i);
    const cookieField = screen.getByLabelText("Cookie header") as HTMLInputElement;
    expect(cookieField.type).toBe("password");
    expect(cookieField.value).toBe("");
    expect(cookieField.disabled).toBe(true);
    expect(
      (screen.getByRole("button", { name: "Save cookie" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);

    fireEvent.click(fallback);
    await waitFor(() => {
      expect(fallback.getAttribute("aria-checked")).toBe("false");
    });
    expect(screen.getByText(BROWSER_FALLBACK_OFF_COPY)).toBeTruthy();
    expect(BROWSER_FALLBACK_OFF_COPY).toMatch(/blocked_challenge/);
    expect(BROWSER_FALLBACK_OFF_COPY).toMatch(/completed_with_errors/);
    expect(BROWSER_FALLBACK_OFF_COPY).toMatch(/skipped as blocked_challenge/i);
    expect(screen.queryByText(BROWSER_FALLBACK_ON_COPY)).toBeNull();

    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Fallback Off Site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://fallback-off.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      name: "Fallback Off Site",
      root_url: "https://fallback-off.example.test/",
      browser_fallback_enabled: false,
    });
    expect(saveSpy.mock.calls[0]?.[0]).not.toHaveProperty("cookie_header");

    // Once saved, the cookie import field becomes usable for the new site.
    expect(await screen.findByLabelText("Cookie header")).toBeTruthy();
    expect(
      (screen.getByLabelText("Cookie header") as HTMLInputElement).disabled,
    ).toBe(false);
  });

  it("defaults browser fallback to on for a saved site when saving unchanged", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    renderSavedSite(api);

    const fallback = (await screen.findByRole("switch", {
      name: /Browser fallback/i,
    })) as HTMLInputElement;
    await waitFor(() => {
      expect(fallback.getAttribute("aria-checked")).toBe("true");
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      site_id: fixtureSiteDocs.site_id,
      browser_fallback_enabled: true,
    });
  });

  it("shows stored status and profile info while keeping the password field empty", async () => {
    const api = new MockApi();
    const storedValue = "session=supersecret";
    await api.setCookieHeader(fixtureSiteDocs.site_id, storedValue);
    renderSavedSite(api);

    expect(
      await screen.findByText(`Stored (${storedValue.length} characters)`),
    ).toBeTruthy();
    expect(
      screen.getByText("Dedicated browser profile exists for this site."),
    ).toBeTruthy();
    expect(screen.queryByText("No imported cookie")).toBeNull();

    const cookieField = screen.getByLabelText("Cookie header") as HTMLInputElement;
    expect(cookieField.type).toBe("password");
    expect(cookieField.value).toBe("");
    expect(screen.queryByDisplayValue(storedValue)).toBeNull();
    expect(screen.getByRole("button", { name: "Replace cookie" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Clear" })).toBeTruthy();
  });

  it("reports a missing dedicated browser profile from session status", async () => {
    const api = new MockApi();
    api.seedSessionStatus(fixtureSiteDocs.site_id, {
      cookie_header_present: false,
      cookie_header_length: 0,
      profile_exists: false,
    });
    renderSavedSite(api);

    expect(await screen.findByText("No imported cookie")).toBeTruthy();
    expect(
      screen.getByText(
        "Dedicated browser profile does not exist yet; it is created when the visible verification browser first opens.",
      ),
    ).toBeTruthy();
  });

  it("saves a cookie header, clears the input, refreshes status, and never echoes the value", async () => {
    const api = new MockApi();
    const setSpy = vi.spyOn(api, "setCookieHeader");
    const statusSpy = vi.spyOn(api, "getSessionStatus");
    const consoleSpies = [
      vi.spyOn(console, "log").mockImplementation(() => undefined),
      vi.spyOn(console, "warn").mockImplementation(() => undefined),
      vi.spyOn(console, "error").mockImplementation(() => undefined),
    ];
    renderSavedSite(api);

    expect(await screen.findByText("No imported cookie")).toBeTruthy();
    const value = "session=abc123";
    const cookieField = screen.getByLabelText("Cookie header") as HTMLInputElement;
    fireEvent.change(cookieField, { target: { value } });
    expect(cookieField.value).toBe(value);
    fireEvent.click(screen.getByRole("button", { name: "Save cookie" }));

    expect(
      await screen.findByText(`Stored (${value.length} characters)`),
    ).toBeTruthy();
    expect(setSpy).toHaveBeenCalledTimes(1);
    expect(setSpy).toHaveBeenCalledWith(fixtureSiteDocs.site_id, value);
    expect(cookieField.value).toBe("");
    await waitFor(() => {
      expect(statusSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(screen.getByRole("button", { name: "Replace cookie" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Clear" })).toBeTruthy();
    expect(document.body.textContent).not.toContain(value);
    for (const spy of consoleSpies) {
      for (const call of spy.mock.calls) {
        expect(JSON.stringify(call)).not.toContain(value);
      }
    }
  });

  it("replaces an existing cookie header through Replace and clears the field", async () => {
    const api = new MockApi();
    await api.setCookieHeader(fixtureSiteDocs.site_id, "old=1");
    const setSpy = vi.spyOn(api, "setCookieHeader");
    renderSavedSite(api);

    expect(await screen.findByText("Stored (5 characters)")).toBeTruthy();
    const field = screen.getByLabelText("Cookie header") as HTMLInputElement;
    expect(field.value).toBe("");
    fireEvent.change(field, { target: { value: "new=2" } });
    fireEvent.click(screen.getByRole("button", { name: "Replace cookie" }));

    expect(await screen.findByText("Stored (5 characters)")).toBeTruthy();
    await waitFor(() => {
      expect(setSpy).toHaveBeenCalledWith(fixtureSiteDocs.site_id, "new=2");
    });
    expect(field.value).toBe("");
    expect(document.body.textContent).not.toContain("new=2");
  });

  it("requires confirmation before clearing a stored cookie header and refreshes status", async () => {
    const api = new MockApi();
    await api.setCookieHeader(fixtureSiteDocs.site_id, "session=stored");
    const clearSpy = vi.spyOn(api, "clearCookieHeader");
    const statusSpy = vi.spyOn(api, "getSessionStatus");
    renderSavedSite(api);

    expect(await screen.findByText("Stored (14 characters)")).toBeTruthy();
    const field = screen.getByLabelText("Cookie header") as HTMLInputElement;
    fireEvent.change(field, { target: { value: "session=typed" } });

    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    let dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("Clear imported cookie")).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(clearSpy).not.toHaveBeenCalled();
    expect(screen.getByText("Stored (14 characters)")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    dialog = await screen.findByRole("dialog");
    const statusCallsBefore = statusSpy.mock.calls.length;
    fireEvent.click(within(dialog).getByRole("button", { name: "Confirm clear" }));

    expect(await screen.findByText("No imported cookie")).toBeTruthy();
    expect(clearSpy).toHaveBeenCalledTimes(1);
    expect(clearSpy).toHaveBeenCalledWith(fixtureSiteDocs.site_id);
    await waitFor(() => {
      expect(statusSpy.mock.calls.length).toBeGreaterThan(statusCallsBefore);
      expect(screen.queryByRole("dialog")).toBeNull();
    });
    expect(field.value).toBe("");
    expect(screen.getByRole("button", { name: "Save cookie" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();
  });

  it("renders backend validation errors for control characters without leaking the header value", async () => {
    const api = new MockApi();
    const setSpy = vi.spyOn(api, "setCookieHeader");
    const consoleSpies = [
      vi.spyOn(console, "log").mockImplementation(() => undefined),
      vi.spyOn(console, "warn").mockImplementation(() => undefined),
      vi.spyOn(console, "error").mockImplementation(() => undefined),
    ];
    renderSavedSite(api);
    expect(await screen.findByText("No imported cookie")).toBeTruthy();

    const invalidValue = "session=abc\u0007def";
    const cookieField = screen.getByLabelText("Cookie header") as HTMLInputElement;
    fireEvent.change(cookieField, { target: { value: invalidValue } });
    fireEvent.click(screen.getByRole("button", { name: "Save cookie" }));

    expect(
      await screen.findByText("Cookie header contains control characters"),
    ).toBeTruthy();
    expect(setSpy).toHaveBeenCalledWith(fixtureSiteDocs.site_id, invalidValue);
    expect(document.body.textContent).not.toContain("session=abc");
    expect(document.body.textContent).not.toContain(invalidValue);
    for (const spy of consoleSpies) {
      for (const call of spy.mock.calls) {
        expect(JSON.stringify(call)).not.toContain("session=abc");
      }
    }
    expect(screen.getByText("No imported cookie")).toBeTruthy();
  });

  it("shows CR/LF backend validation text without echoing the rejected header", async () => {
    const api = new MockApi();
    const rejected = "session=abcX-Evil: 1";
    vi.spyOn(api, "setCookieHeader").mockRejectedValueOnce({
      code: "validation_error",
      message: "Cookie header contains control characters",
      field: "cookie_header",
    });
    renderSavedSite(api);
    expect(await screen.findByText("No imported cookie")).toBeTruthy();

    const cookieField = screen.getByLabelText("Cookie header") as HTMLInputElement;
    fireEvent.change(cookieField, { target: { value: `${rejected}\r\n` } });
    fireEvent.click(screen.getByRole("button", { name: "Save cookie" }));

    expect(
      await screen.findByText("Cookie header contains control characters"),
    ).toBeTruthy();
    expect(document.body.textContent).not.toContain(rejected);
    expect(screen.queryByText(new RegExp(rejected))).toBeNull();
  });

  it("shows clear failures inline and keeps the stored cookie status", async () => {
    const api = new MockApi();
    await api.setCookieHeader(fixtureSiteDocs.site_id, "session=stored");
    vi.spyOn(api, "clearCookieHeader").mockRejectedValueOnce({
      code: "storage_error",
      message: "secret store locked",
      field: null,
    });
    renderSavedSite(api);
    expect(await screen.findByText("Stored (14 characters)")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm clear" }),
    );
    expect(
      await within(dialog).findByText("Could not clear cookie header"),
    ).toBeTruthy();
    expect(within(dialog).getByText("secret store locked")).toBeTruthy();
    expect(screen.getByText("Stored (14 characters)")).toBeTruthy();
    expect(
      (within(dialog).getByRole("button", {
        name: "Confirm clear",
      }) as HTMLButtonElement).disabled,
    ).toBe(false);
  });

  it("disables cookie controls after an initial status failure and recovers on Retry status", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getSessionStatus").mockRejectedValueOnce({
      code: "storage_error",
      message: "session db offline",
      field: null,
    });
    renderSavedSite(api);
    expect(
      await screen.findByText("Could not load session status"),
    ).toBeTruthy();
    expect(screen.getByText("session db offline")).toBeTruthy();
    expect(
      screen.getByText(/Session status is unavailable; retry loading status/),
    ).toBeTruthy();
    expect(
      screen.queryByText(/Available after the site is saved/),
    ).toBeNull();
    const cookieField = screen.getByLabelText("Cookie header") as HTMLInputElement;
    expect(cookieField.disabled).toBe(true);
    const save = screen.getByRole("button", {
      name: "Save cookie",
    }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Retry status" }));
    expect(await screen.findByText("No imported cookie")).toBeTruthy();
    expect(screen.queryByText("Could not load session status")).toBeNull();
    expect(cookieField.disabled).toBe(false);
    expect(
      (screen.getByRole("button", { name: "Save cookie" }) as HTMLButtonElement)
        .disabled,
    ).toBe(false);
  });

  it("does not let a stale initial status response overwrite a newer save status", async () => {
    const api = new MockApi();
    const originalGetStatus = api.getSessionStatus.bind(api);
    let resolveInitial!: (status: SessionStatus) => void;
    let firstCall = true;
    vi.spyOn(api, "getSessionStatus").mockImplementation((siteId) => {
      if (firstCall) {
        firstCall = false;
        return new Promise<SessionStatus>((resolve) => {
          resolveInitial = resolve;
        });
      }
      return originalGetStatus(siteId);
    });
    renderSavedSite(api);
    const value = "session=fresh";
    const cookieField = (await screen.findByLabelText(
      "Cookie header",
    )) as HTMLInputElement;
    fireEvent.change(cookieField, { target: { value } });
    fireEvent.click(screen.getByRole("button", { name: "Save cookie" }));
    expect(
      await screen.findByText(`Stored (${value.length} characters)`),
    ).toBeTruthy();

    await act(async () => {
      resolveInitial({
        cookie_header_present: false,
        cookie_header_length: 0,
        profile_exists: true,
      });
    });
    expect(
      screen.getByText(`Stored (${value.length} characters)`),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: "Replace cookie" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Clear" })).toBeTruthy();
    expect(screen.queryByText("No imported cookie")).toBeNull();
  });

  it("resets the cookie field and status when switching saved sites", async () => {
    const api = new MockApi();
    await api.setCookieHeader(fixtureSiteDocs.site_id, "session=stored");
    const view = renderSavedSite(api);
    expect(await screen.findByText("Stored (14 characters)")).toBeTruthy();
    const field = screen.getByLabelText("Cookie header") as HTMLInputElement;
    fireEvent.change(field, { target: { value: "session=typed" } });
    expect(field.value).toBe("session=typed");

    view.rerender(
      <Providers api={api}>
        <SiteEditor siteId={fixtureSiteIds.xss} navigate={vi.fn()} />
      </Providers>,
    );
    expect(await screen.findByText("No imported cookie")).toBeTruthy();
    const nextField = screen.getByLabelText(
      "Cookie header",
    ) as HTMLInputElement;
    expect(nextField.value).toBe("");
    expect(screen.queryByText("Stored (14 characters)")).toBeNull();
    expect(screen.getByRole("button", { name: "Save cookie" })).toBeTruthy();
  });

  it("persists browser_fallback_enabled false when Start run saves a dirty site", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    const startSpy = vi.spyOn(api, "startRun");
    renderSavedSite(api);
    expect(await screen.findByText("No imported cookie")).toBeTruthy();
    const fallback = (await screen.findByRole("switch", {
      name: /Browser fallback/i,
    })) as HTMLInputElement;
    fireEvent.click(fallback);
    await waitFor(() => {
      expect(fallback.getAttribute("aria-checked")).toBe("false");
    });

    fireEvent.click(screen.getByRole("button", { name: "Start run" }));
    await waitFor(() => {
      expect(startSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy).toHaveBeenCalledTimes(1);
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      site_id: fixtureSiteDocs.site_id,
      browser_fallback_enabled: false,
    });
    const storedSite = (await api.listSites()).find(
      (site) => site.site_id === fixtureSiteDocs.site_id,
    );
    expect(storedSite?.browser_fallback_enabled).toBe(false);
    const startedRunId = startSpy.mock.calls[0]?.[0]?.site_id;
    expect(startedRunId).toBe(fixtureSiteDocs.site_id);
  });
});
