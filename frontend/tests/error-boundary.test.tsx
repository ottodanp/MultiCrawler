import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { Providers } from "@/components/providers";
import { MockApi } from "@/lib/ipc/mock-api";

vi.mock("@/features/settings/SettingsView", () => ({
  SettingsView: () => {
    throw new Error("settings view exploded");
  },
}));

describe("ErrorBoundary route integration", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
    vi.spyOn(console, "error").mockImplementation(() => undefined);
  });

  it("catches a thrown routed view, shows an accessible fallback, and returns to Dashboard with a button", async () => {
    window.history.replaceState(null, "", "#/settings");
    const api = new MockApi();
    const { container } = render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    const fallback = await screen.findByTestId("error-boundary-fallback");
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("Something went wrong");
    expect(fallback.textContent).toContain("settings view exploded");
    expect(fallback.querySelector("img")).toBeNull();
    expect(fallback.querySelector("script")).toBeNull();
    // The shell navigation rail remains available around the failed view.
    expect(
      screen.getByRole("navigation", { name: "Workspace" }),
    ).toBeTruthy();

    const returnButton = screen.getByRole("button", {
      name: "Return to Dashboard",
    }) as HTMLButtonElement;
    expect(returnButton.tagName).toBe("BUTTON");
    await waitFor(() => {
      expect(document.activeElement).toBe(returnButton);
    });

    fireEvent.click(returnButton);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Dashboard" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByTestId("error-boundary-fallback")).toBeNull();
    });
    expect(window.location.hash).toBe("#/");
    expect(container.querySelector('[data-empty-state]')).toBeNull();
  });

  it("renders a literal error detail even when the thrown message contains hostile markup", async () => {
    const hostile =
      '<img src=x onerror="window.__mc_boundary_xss=1"><script>window.__mc_boundary_xss=2</script>';
    const globalWindow = window as unknown as Record<string, unknown>;
    delete globalWindow.__mc_boundary_xss;
    function HostileCrash(): never {
      throw new Error(hostile);
    }
    const api = new MockApi();
    const { container } = render(
      <Providers api={api}>
        <ErrorBoundary>
          <HostileCrash />
        </ErrorBoundary>
      </Providers>,
    );
    const fallback = await screen.findByTestId("error-boundary-fallback");
    expect(fallback.textContent).toContain(hostile);
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    expect(globalWindow.__mc_boundary_xss).toBeUndefined();
  });
});
