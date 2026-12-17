import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import {
  PICKER_CANCELLED_COPY,
  PICKER_SELECTED_COPY,
  SETTINGS_SAVED_COPY,
  SettingsView,
} from "@/features/settings/SettingsView";
import { OUTPUT_ROOT_COPY } from "@/features/settings/OutputRootField";
import { fixtureAppSettings } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import { appStoreReducer, initialAppStoreState, useAppStore } from "@/lib/store/app-store";
import type { AppSettings } from "@/lib/ipc/types";

function renderSettings(api: MockApi) {
  return render(
    <Providers api={api}>
      <SettingsView />
    </Providers>,
  );
}

function StoreSettingsProbe() {
  const { state } = useAppStore();
  return <div data-testid="store-settings">{JSON.stringify(state.settings)}</div>;
}

describe("SettingsView", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("loads saved settings, shows a read-only root, and renders only the two settings controls", async () => {
    const api = new MockApi();
    const getSpy = vi.spyOn(api, "getAppSettings");
    const saveSpy = vi.spyOn(api, "saveAppSettings");
    const pickSpy = vi.spyOn(api, "pickOutputRoot");
    renderSettings(api);

    const outputRoot = (await screen.findByLabelText("Output root")) as HTMLInputElement;
    const concurrency = screen.getByLabelText("Global concurrency") as HTMLInputElement;
    expect(outputRoot.readOnly).toBe(true);
    expect(outputRoot.value).toBe(fixtureAppSettings.output_root);
    expect(concurrency.value).toBe(String(fixtureAppSettings.global_concurrency));
    expect(screen.getByText(OUTPUT_ROOT_COPY)).toBeTruthy();
    expect(OUTPUT_ROOT_COPY).toMatch(/only after you click Save/i);
    expect(OUTPUT_ROOT_COPY).toMatch(/Existing run outputs are not moved or changed/i);
    expect(getSpy).toHaveBeenCalled();
    expect(saveSpy).not.toHaveBeenCalled();
    expect(pickSpy).not.toHaveBeenCalled();
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(screen.getAllByRole("textbox")).toHaveLength(2);
    expect(screen.getByRole("button", { name: "Change folder" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Save" })).toBeTruthy();

    // On edit the read-only root cannot be changed by typing.
    fireEvent.change(outputRoot, { target: { value: "E:\\Typed" } });
    expect(outputRoot.value).toBe(fixtureAppSettings.output_root);
  });

  it("saves a changed global concurrency with exact AppSettings fields, updates the store, and shows success feedback", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveAppSettings");
    render(
      <Providers api={api}>
        <SettingsView />
        <StoreSettingsProbe />
      </Providers>,
    );

    const concurrency = (await screen.findByLabelText(
      "Global concurrency",
    )) as HTMLInputElement;
    fireEvent.change(concurrency, { target: { value: "12" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText(SETTINGS_SAVED_COPY)).toBeTruthy();
    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy).toHaveBeenCalledWith({
      output_root: fixtureAppSettings.output_root,
      global_concurrency: 12,
    });
    await waitFor(() => {
      expect(screen.getByTestId("store-settings").textContent).toContain(
        '"global_concurrency":12',
      );
    });
    expect(
      await screen.findByText("Settings saved."),
    ).toBeTruthy();
    expect(screen.getByRole("status").textContent).toContain(
      "Settings saved.",
    );
  });

  it("rejects 0, 129, and non-numeric concurrency inline without calling saveAppSettings", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveAppSettings");
    renderSettings(api);
    const concurrency = (await screen.findByLabelText(
      "Global concurrency",
    )) as HTMLInputElement;
    const save = screen.getByRole("button", { name: "Save" });

    for (const [value, message] of [
      ["0", "Global concurrency must be between 1 and 128."],
      ["129", "Global concurrency must be between 1 and 128."],
      ["abc", "Global concurrency must be a whole number."],
    ] as const) {
      fireEvent.change(concurrency, { target: { value } });
      fireEvent.click(save);
      expect(await screen.findByText(message)).toBeTruthy();
      expect(concurrency.getAttribute("aria-invalid")).toBe("true");
      expect(saveSpy).not.toHaveBeenCalled();
    }
  });

  it("uses pickOutputRoot to pick a folder, updates the draft, then saves the chosen retained root", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveAppSettings");
    const newRoot = "D:\\Crawler Output";
    api.queueOutputRootChoice(newRoot);
    renderSettings(api);

    const outputRoot = (await screen.findByLabelText("Output root")) as HTMLInputElement;
    fireEvent.click(screen.getByRole("button", { name: "Change folder" }));

    await waitFor(() => {
      expect(outputRoot.value).toBe(newRoot);
    });
    expect(await screen.findByText(PICKER_SELECTED_COPY)).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(SETTINGS_SAVED_COPY)).toBeTruthy();
    expect(saveSpy).toHaveBeenCalledWith({
      output_root: newRoot,
      global_concurrency: fixtureAppSettings.global_concurrency,
    });
    expect((await api.getAppSettings()).output_root).toBe(newRoot);
  });

  it("leaves the saved root unchanged and makes no save call when the picker is cancelled", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveAppSettings");
    api.queueOutputRootCancel();
    renderSettings(api);

    const outputRoot = (await screen.findByLabelText("Output root")) as HTMLInputElement;
    fireEvent.click(screen.getByRole("button", { name: "Change folder" }));
    expect(await screen.findByText(PICKER_CANCELLED_COPY)).toBeTruthy();
    expect(outputRoot.value).toBe(fixtureAppSettings.output_root);
    expect(saveSpy).not.toHaveBeenCalled();
    expect((await api.getAppSettings()).output_root).toBe(
      fixtureAppSettings.output_root,
    );
  });

  it("reverts an unsaved picked draft to the saved root when the picker is cancelled", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveAppSettings");
    const draftRoot = "D:\\Unsaved Draft Root";
    api.queueOutputRootChoice(draftRoot);
    api.queueOutputRootCancel();
    renderSettings(api);

    const outputRoot = (await screen.findByLabelText("Output root")) as HTMLInputElement;
    const change = screen.getByRole("button", { name: "Change folder" });
    fireEvent.click(change);
    await waitFor(() => {
      expect(outputRoot.value).toBe(draftRoot);
    });
    expect(screen.getByText(PICKER_SELECTED_COPY)).toBeTruthy();
    expect(
      screen.getByText(/Selected folder is not saved yet/),
    ).toBeTruthy();

    fireEvent.click(change);
    await waitFor(() => {
      expect(outputRoot.value).toBe(fixtureAppSettings.output_root);
    });
    expect(await screen.findByText(PICKER_CANCELLED_COPY)).toBeTruthy();
    expect(screen.queryByText(/Selected folder is not saved yet/)).toBeNull();
    expect(saveSpy).not.toHaveBeenCalled();

    // Saving after cancel keeps the saved root.
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(SETTINGS_SAVED_COPY)).toBeTruthy();
    expect(saveSpy).toHaveBeenCalledWith({
      output_root: fixtureAppSettings.output_root,
      global_concurrency: fixtureAppSettings.global_concurrency,
    });
  });

  it("guards Save against a double click while the request is pending", async () => {
    const api = new MockApi();
    let resolveSave!: (settings: AppSettings) => void;
    const deferred = new Promise<AppSettings>((resolve) => {
      resolveSave = resolve;
    });
    const saveSpy = vi
      .spyOn(api, "saveAppSettings")
      .mockReturnValueOnce(deferred);
    renderSettings(api);
    const save = (await screen.findByRole("button", {
      name: "Save",
    })) as HTMLButtonElement;

    fireEvent.click(save);
    fireEvent.click(save);
    expect(saveSpy).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(save.disabled).toBe(true);
    });
    fireEvent.click(save);
    expect(saveSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveSave({
        output_root: fixtureAppSettings.output_root,
        global_concurrency: fixtureAppSettings.global_concurrency,
      });
    });
    await waitFor(() => {
      expect(save.disabled).toBe(false);
    });
  });

  it("guards Change folder against a double click while the picker is pending", async () => {
    const api = new MockApi();
    let resolvePick!: (choice: { path: string | null }) => void;
    const deferred = new Promise<{ path: string | null }>((resolve) => {
      resolvePick = resolve;
    });
    const pickSpy = vi
      .spyOn(api, "pickOutputRoot")
      .mockReturnValueOnce(deferred);
    renderSettings(api);
    const outputRoot = (await screen.findByLabelText(
      "Output root",
    )) as HTMLInputElement;
    const change = screen.getByRole("button", {
      name: "Change folder",
    }) as HTMLButtonElement;

    fireEvent.click(change);
    fireEvent.click(change);
    expect(pickSpy).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(change.disabled).toBe(true);
    });
    fireEvent.click(change);
    expect(pickSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolvePick({ path: null });
    });
    expect(await screen.findByText(PICKER_CANCELLED_COPY)).toBeTruthy();
    await waitFor(() => {
      expect(change.disabled).toBe(false);
    });
    expect(outputRoot.value).toBe(fixtureAppSettings.output_root);
  });

  it("surfaces picker failures inline without changing the draft root", async () => {
    const api = new MockApi();
    vi.spyOn(api, "pickOutputRoot").mockRejectedValueOnce({
      code: "dialog_error",
      message: "Native folder dialog unavailable",
      field: null,
    });
    renderSettings(api);

    const outputRoot = (await screen.findByLabelText("Output root")) as HTMLInputElement;
    fireEvent.click(screen.getByRole("button", { name: "Change folder" }));
    expect(
      await screen.findByText("Native folder dialog unavailable"),
    ).toBeTruthy();
    expect(screen.getByText("Could not choose folder")).toBeTruthy();
    expect(outputRoot.value).toBe(fixtureAppSettings.output_root);
  });

  it("maps backend output_root and global_concurrency field errors inline and keeps input", async () => {
    const api = new MockApi();
    const saveSpy = vi
      .spyOn(api, "saveAppSettings")
      .mockRejectedValueOnce({
        code: "validation_error",
        message: "output_root is outside the allowed root",
        field: "output_root",
      })
      .mockRejectedValueOnce({
        code: "validation_error",
        message: "global_concurrency rejected by backend",
        field: "global_concurrency",
      });
    renderSettings(api);

    const outputRoot = (await screen.findByLabelText("Output root")) as HTMLInputElement;
    const concurrency = screen.getByLabelText("Global concurrency") as HTMLInputElement;
    fireEvent.change(concurrency, { target: { value: "9" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(
      await screen.findByText("output_root is outside the allowed root"),
    ).toBeTruthy();
    expect(outputRoot.getAttribute("aria-invalid")).toBe("true");
    expect(concurrency.value).toBe("9");

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText("global_concurrency rejected by backend"),
    ).toBeTruthy();
    expect(concurrency.value).toBe("9");
    expect(saveSpy).toHaveBeenCalledTimes(2);
  });

  it("disables save and folder controls while saving and shows form errors for non-field failures", async () => {
    const api = new MockApi();
    let resolveSave!: (settings: AppSettings) => void;
    const deferred = new Promise<AppSettings>((resolve) => {
      resolveSave = resolve;
    });
    vi.spyOn(api, "saveAppSettings").mockReturnValueOnce(deferred);
    renderSettings(api);

    const save = (await screen.findByRole("button", {
      name: "Save",
    })) as HTMLButtonElement;
    const change = screen.getByRole("button", {
      name: "Change folder",
    }) as HTMLButtonElement;
    fireEvent.click(save);
    await waitFor(() => {
      expect(save.disabled).toBe(true);
      expect(change.disabled).toBe(true);
    });
    await act(async () => {
      resolveSave({
        output_root: fixtureAppSettings.output_root,
        global_concurrency: fixtureAppSettings.global_concurrency,
      });
    });
    await waitFor(() => {
      expect(save.disabled).toBe(false);
      expect(change.disabled).toBe(false);
    });
  });

  it("shows a non-field save failure as a form error and keeps the draft", async () => {
    const api = new MockApi();
    vi.spyOn(api, "saveAppSettings").mockRejectedValueOnce({
      code: "storage_error",
      message: "app database unavailable",
      field: null,
    });
    renderSettings(api);
    const concurrency = (await screen.findByLabelText(
      "Global concurrency",
    )) as HTMLInputElement;
    fireEvent.change(concurrency, { target: { value: "10" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText("Could not save app settings"),
    ).toBeTruthy();
    expect(screen.getByText("app database unavailable")).toBeTruthy();
    expect(concurrency.value).toBe("10");
  });

  it("handles load errors with retry and reloads the settings view", async () => {
    const api = new MockApi();
    const getSpy = vi.spyOn(api, "getAppSettings");
    getSpy.mockRejectedValue({
      code: "storage_error",
      message: "settings table locked",
      field: null,
    });
    renderSettings(api);

    expect(
      await screen.findByText("Could not load app settings"),
    ).toBeTruthy();
    expect(screen.getByText("settings table locked")).toBeTruthy();
    expect(screen.queryByLabelText("Output root")).toBeNull();

    getSpy.mockResolvedValue({
      ...fixtureAppSettings,
      global_concurrency: 14,
    });
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    const concurrency = (await screen.findByLabelText(
      "Global concurrency",
    )) as HTMLInputElement;
    expect(concurrency.value).toBe("14");
  });

  it("wires the #/settings route to the real view with no placeholder controls", async () => {
    window.history.replaceState(null, "", "#/settings");
    const api = new MockApi();
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeTruthy();
    expect(await screen.findByLabelText("Output root")).toBeTruthy();
    expect(screen.queryByText(/Output root: —/)).toBeNull();
    expect(screen.getByLabelText("Global concurrency")).toBeTruthy();
  });

  it("resyncs app settings on resubscribe without changing the gate", async () => {
    const api = new MockApi();
    await api.saveAppSettings({
      ...fixtureAppSettings,
      global_concurrency: 16,
    });
    function ResubscribeProbe() {
      const { state, resubscribeEvents } = useAppStore();
      return (
        <div>
          <div data-testid="store-concurrency">
            {state.settings?.global_concurrency ?? "none"}
          </div>
          <button
            type="button"
            onClick={() => {
              void resubscribeEvents();
            }}
          >
            Resubscribe
          </button>
        </div>
      );
    }
    render(
      <Providers api={api}>
        <ResubscribeProbe />
      </Providers>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("store-concurrency").textContent).toBe("16");
    });
    await api.saveAppSettings({
      ...fixtureAppSettings,
      global_concurrency: 5,
    });
    fireEvent.click(screen.getByRole("button", { name: "Resubscribe" }));
    await waitFor(() => {
      expect(screen.getByTestId("store-concurrency").textContent).toBe("5");
    });
  });

  it("reduces settings_loaded and keeps app-wide state resyncable", () => {
    const state = appStoreReducer(initialAppStoreState, {
      type: "settings_loaded",
      settings: { output_root: "C:\\Runs", global_concurrency: 7 },
    });
    expect(state.settings).toEqual({
      output_root: "C:\\Runs",
      global_concurrency: 7,
    });
  });
});

describe("MockApi settings parity", () => {
  it("accepts the saved root, rejects unretained/relative roots, and validates concurrency 1-128", async () => {
    const api = new MockApi();
    expect(await api.getAppSettings()).toEqual(fixtureAppSettings);

    await expect(
      api.saveAppSettings({
        output_root: "D:\\Not-Picked",
        global_concurrency: 8,
      }),
    ).rejects.toMatchObject({ code: "validation_error", field: "output_root" });
    await expect(
      api.saveAppSettings({
        output_root: "relative\\root",
        global_concurrency: 8,
      }),
    ).rejects.toMatchObject({ code: "validation_error", field: "output_root" });
    await expect(
      api.saveAppSettings({
        output_root: fixtureAppSettings.output_root,
        global_concurrency: 0,
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      field: "global_concurrency",
    });
    await expect(
      api.saveAppSettings({
        output_root: fixtureAppSettings.output_root,
        global_concurrency: 129,
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      field: "global_concurrency",
    });
    expect(await api.getAppSettings()).toEqual(fixtureAppSettings);
  });

  it("retains picker-selected paths, supports cancel, and rejects a root that was never picked", async () => {
    const api = new MockApi();
    api.queueOutputRootCancel();
    expect(await api.pickOutputRoot()).toEqual({ path: null });
    await expect(
      api.saveAppSettings({
        output_root: "E:\\Cancelled",
        global_concurrency: 8,
      }),
    ).rejects.toMatchObject({ field: "output_root" });

    api.queueOutputRootChoice("E:\\Picked Root");
    expect(await api.pickOutputRoot()).toEqual({ path: "E:\\Picked Root" });
    const saved = await api.saveAppSettings({
      output_root: "E:\\Picked Root",
      global_concurrency: 11,
    });
    expect(saved).toEqual({
      output_root: "E:\\Picked Root",
      global_concurrency: 11,
    });
    expect(await api.getAppSettings()).toEqual(saved);
    expect(await api.pickOutputRoot()).toEqual(await api.pickOutputRoot());
  });

  it("does not mutate the saved root when the picker is cancelled and keeps returned settings cloned", async () => {
    const api = new MockApi();
    const before = await api.getAppSettings();
    api.queueOutputRootCancel();
    await api.pickOutputRoot();
    const after = await api.getAppSettings();
    expect(after).toEqual(before);
    after.output_root = "Z:\\Mutated";
    expect((await api.getAppSettings()).output_root).toBe(before.output_root);
  });
});
