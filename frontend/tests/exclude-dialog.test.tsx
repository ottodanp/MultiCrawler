import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Providers } from "@/components/providers";
import { ExcludeSubdomainDialog } from "@/features/runs/ExcludeSubdomainDialog";
import {
  fixtureRunIds,
  fixtureSubdomainBlog,
  fixtureSubdomainExcluded,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { SubdomainRecord } from "@/lib/ipc/types";

function renderDialog(
  api: MockApi,
  overrides: {
    host?: string;
    onClose?: () => void;
    onExcluded?: (record: SubdomainRecord) => void;
  } = {},
) {
  const onClose = overrides.onClose ?? vi.fn();
  const onExcluded = overrides.onExcluded ?? vi.fn();
  render(
    <Providers api={api}>
      <ExcludeSubdomainDialog
        runId={fixtureRunIds.primary}
        host={overrides.host ?? fixtureSubdomainBlog.host}
        open
        onClose={onClose}
        onExcluded={onExcluded}
      />
    </Providers>,
  );
  return { onClose, onExcluded };
}

describe("ExcludeSubdomainDialog", () => {
  it("states the exact-host, permanent, queued-work, evidence, files, verification, and no-re-include consequences", async () => {
    const api = new MockApi();
    renderDialog(api);

    const dialog = await screen.findByRole("dialog");
    const text = dialog.textContent ?? "";
    expect(text).toContain(fixtureSubdomainBlog.host);
    expect(text).toMatch(/exact host only/i);
    expect(text).toMatch(/permanent for this run/i);
    expect(text).toMatch(/no re-include/i);
    expect(text).toMatch(/queued work/i);
    expect(text).toMatch(/in-flight requests/i);
    expect(text).toMatch(/links\/excluded\.csv/);
    expect(text).toMatch(/committed files/i);
    expect(text).toMatch(/kept/i);
    expect(text).toMatch(/open verification window/i);
    expect(text).toMatch(/closes/i);
    expect(text).toMatch(/withheld from active findings/i);
    expect(text).toMatch(/cannot be undone/i);
  });

  it("makes no API call when cancelled", async () => {
    const api = new MockApi();
    const excludeSpy = vi.spyOn(api, "excludeSubdomain");
    const onClose = vi.fn();
    renderDialog(api, { onClose });

    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(excludeSpy).not.toHaveBeenCalled();
  });

  it("calls excludeSubdomain once, disables the confirm button while pending, and applies the returned row", async () => {
    const api = new MockApi();
    const excludedRecord: SubdomainRecord = {
      ...fixtureSubdomainBlog,
      excluded_at: fixtureSubdomainExcluded.excluded_at,
    };
    let resolveExclude!: (record: SubdomainRecord) => void;
    const deferred = new Promise<SubdomainRecord>((resolve) => {
      resolveExclude = resolve;
    });
    const excludeSpy = vi
      .spyOn(api, "excludeSubdomain")
      .mockReturnValueOnce(deferred);
    const onClose = vi.fn();
    const onExcluded = vi.fn();
    renderDialog(api, { onClose, onExcluded });

    const dialog = await screen.findByRole("dialog");
    const confirm = within(dialog).getByRole("button", {
      name: "Confirm exclude",
    }) as HTMLButtonElement;
    fireEvent.click(confirm);

    await waitFor(() => {
      expect(confirm.disabled).toBe(true);
    });
    expect(excludeSpy).toHaveBeenCalledTimes(1);
    expect(excludeSpy).toHaveBeenCalledWith(
      fixtureRunIds.primary,
      fixtureSubdomainBlog.host,
    );

    fireEvent.click(confirm);
    expect(excludeSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveExclude(excludedRecord);
    });
    expect(onExcluded).toHaveBeenCalledWith(excludedRecord);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows the backend error message via toast when exclusion fails", async () => {
    const api = new MockApi();
    vi.spyOn(api, "excludeSubdomain").mockRejectedValueOnce({
      code: "invalid_state",
      message: "Host is already excluded",
      field: "host",
    });
    const onClose = vi.fn();
    const onExcluded = vi.fn();
    renderDialog(api, { onClose, onExcluded });

    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm exclude" }),
    );

    expect(await screen.findByText("Host is already excluded")).toBeTruthy();
    expect(onExcluded).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
