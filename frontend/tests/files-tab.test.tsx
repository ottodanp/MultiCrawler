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
import { FilesTab } from "@/features/runs/FilesTab";
import {
  FIXTURE_XSS_NAME,
  fixtureRunConfigSnapshot,
  fixtureRunIds,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { FileListing } from "@/lib/ipc/types";

function renderFiles(api: MockApi) {
  return render(
    <Providers api={api}>
      <FilesTab runId={fixtureRunIds.primary} />
    </Providers>,
  );
}

function rowFor(text: string): HTMLElement {
  const row = screen.getByText(text).closest("tr");
  if (!row) {
    throw new Error(`No row for ${text}`);
  }
  return row;
}

describe("FilesTab", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("browses saved/ and mirror/ directories with sizes and excluded labels, and never renders file contents", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunFiles");
    const { container } = renderFiles(api);

    const rootTable = await screen.findByRole("table", {
      name: "Files in run folder",
    });
    expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    expect(
      within(rootTable).getByRole("button", { name: "Open folder saved" }),
    ).toBeTruthy();
    expect(
      within(rootTable).getByRole("button", { name: "Open folder mirror" }),
    ).toBeTruthy();

    fireEvent.click(
      within(rootTable).getByRole("button", { name: "Open folder saved" }),
    );
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, "saved");
    });
    const savedTable = await screen.findByRole("table", {
      name: "Files in saved",
    });
    expect(within(savedTable).getByText("index.html")).toBeTruthy();
    expect(within(savedTable).getByText("2.0 KB")).toBeTruthy();
    expect(
      within(savedTable).getByRole("button", { name: "Open folder assets" }),
    ).toBeTruthy();
    const legacyRow = rowFor("legacy.html");
    expect(within(legacyRow).getByText("512 B")).toBeTruthy();
    expect(within(legacyRow).getByText("Excluded")).toBeTruthy();
    expect(
      screen.getByText(/File contents are never displayed in the app/),
    ).toBeTruthy();

    fireEvent.click(
      within(savedTable).getByRole("button", { name: "Open folder assets" }),
    );
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(
        fixtureRunIds.primary,
        "saved/assets",
      );
    });
    expect(
      await screen.findByRole("table", { name: "Files in saved/assets" }),
    ).toBeTruthy();
    expect(await screen.findByText("app.js")).toBeTruthy();
    expect(screen.getByText("1.0 KB")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Up one folder" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(
        fixtureRunIds.primary,
        "saved",
      );
    });
    await screen.findByRole("table", { name: "Files in saved" });

    fireEvent.click(screen.getByRole("button", { name: "Run folder" }));
    await screen.findByRole("table", { name: "Files in run folder" });

    fireEvent.click(
      screen.getByRole("button", { name: "Open folder mirror" }),
    );
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(
        fixtureRunIds.primary,
        "mirror",
      );
    });
    const mirrorTable = await screen.findByRole("table", {
      name: "Files in mirror",
    });
    expect(within(mirrorTable).getByText("index.html")).toBeTruthy();
    expect(within(mirrorTable).getByText("4.0 KB")).toBeTruthy();

    expect(container.querySelector("script")).toBeNull();
    expect(screen.queryByRole("button", { name: "Open saved folder" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Open mirror folder" })).toBeNull();
  });

  it("offers Open folder only for enabled saved/mirror folders and hides it for a missing folder", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getRunConfig").mockResolvedValue({
      ...fixtureRunConfigSnapshot,
      save_raw_responses: true,
      mirror_site: true,
    });
    const openFolderSpy = vi.spyOn(api, "openRunFolder");
    const originalList = api.listRunFiles.bind(api);
    vi.spyOn(api, "listRunFiles").mockImplementation(
      async (runId: string, directory?: string): Promise<FileListing> => {
        if (directory === "saved") {
          return {
            directory: "saved",
            entries: [],
            total_files: 0,
            total_bytes: 0,
            missing: true,
          };
        }
        return originalList(runId, directory);
      },
    );
    renderFiles(api);

    const openSaved = await screen.findByRole("button", {
      name: "Open saved folder",
    });
    const openMirror = await screen.findByRole("button", {
      name: "Open mirror folder",
    });
    fireEvent.click(openSaved);
    await waitFor(() => {
      expect(openFolderSpy).toHaveBeenCalledWith(
        fixtureRunIds.primary,
        "saved",
      );
    });
    fireEvent.click(openMirror);
    await waitFor(() => {
      expect(openFolderSpy).toHaveBeenCalledWith(
        fixtureRunIds.primary,
        "mirror",
      );
    });

    const rootTable = await screen.findByRole("table", {
      name: "Files in run folder",
    });
    fireEvent.click(
      within(rootTable).getByRole("button", { name: "Open folder saved" }),
    );
    expect(
      await screen.findByRole("heading", { name: "Folder missing" }),
    ).toBeTruthy();
    expect(
      screen.getByText(/The saved folder is missing from this run directory/),
    ).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "Open saved folder" }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: "Open mirror folder" }),
    ).toBeTruthy();

    fireEvent.click(
      screen.getByRole("button", { name: "Back to run folder" }),
    );
    expect(
      await screen.findByRole("table", { name: "Files in run folder" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Open saved folder" }),
    ).toBeTruthy();
  });

  it("retries a failed output settings load and recovers Open folder actions", async () => {
    const api = new MockApi();
    const configSpy = vi
      .spyOn(api, "getRunConfig")
      .mockRejectedValueOnce({
        code: "storage_error",
        message: "config unavailable",
        field: null,
      })
      .mockResolvedValue({
        ...fixtureRunConfigSnapshot,
        save_raw_responses: true,
        mirror_site: true,
      });
    renderFiles(api);

    expect(
      await screen.findByText(
        /Could not load output settings: config unavailable/,
      ),
    ).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "Open saved folder" }),
    ).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Open mirror folder" }),
    ).toBeNull();

    fireEvent.click(
      screen.getByRole("button", { name: "Retry output settings" }),
    );
    expect(
      await screen.findByRole("button", { name: "Open saved folder" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Open mirror folder" }),
    ).toBeTruthy();
    expect(configSpy).toHaveBeenCalledTimes(2);
  });

  it("shows a file listing error with Retry recovery", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunFiles")
      .mockRejectedValueOnce({
        code: "storage_error",
        message: "file listing unavailable",
        field: null,
      });
    renderFiles(api);

    expect(await screen.findByText("file listing unavailable")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByRole("table", { name: "Files in run folder" }),
    ).toBeTruthy();
    expect(listSpy).toHaveBeenCalledTimes(2);
  });

  it("shows output config load failure without open-folder actions and reports openRunFolder errors", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getRunConfig").mockRejectedValueOnce({
      code: "storage_error",
      message: "config unavailable",
      field: null,
    });
    renderFiles(api);

    expect(
      await screen.findByText(/Could not load output settings: config unavailable/),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Open saved folder" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Open mirror folder" })).toBeNull();
  });

  it("shows a toast when opening an enabled folder fails", async () => {
    const api = new MockApi();
    vi.spyOn(api, "getRunConfig").mockResolvedValue({
      ...fixtureRunConfigSnapshot,
      save_raw_responses: true,
    });
    vi.spyOn(api, "openRunFolder").mockRejectedValueOnce({
      code: "not_found",
      message: "Output folder is missing",
      field: null,
    });
    renderFiles(api);

    fireEvent.click(
      await screen.findByRole("button", { name: "Open saved folder" }),
    );
    expect(
      await screen.findByText(
        /Could not open folder: Output folder is missing/,
      ),
    ).toBeTruthy();
  });

  it("refreshes the current directory after debounced files data changes and ignores other kinds", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunFiles");
    renderFiles(api);

    const rootTable = await screen.findByRole("table", {
      name: "Files in run folder",
    });
    fireEvent.click(
      within(rootTable).getByRole("button", { name: "Open folder saved" }),
    );
    await screen.findByRole("table", { name: "Files in saved" });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, "saved");
    });
    const callsBefore = listSpy.mock.calls.length;

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 60,
        kinds: ["files"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy.mock.calls.length).toBe(callsBefore + 1);
      },
      { timeout: 1500 },
    );
    expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, "saved");
    expect(
      await screen.findByRole("table", { name: "Files in saved" }),
    ).toBeTruthy();

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: "other-run",
        seq: 1,
        kinds: ["files"],
      });
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 61,
        kinds: ["links"],
      });
    });
    await new Promise((resolve) => setTimeout(resolve, 350));
    expect(listSpy.mock.calls.length).toBe(callsBefore + 1);
  });

  it("renders hostile file names as literal text without HTML injection", async () => {
    const api = new MockApi();
    const originalList = api.listRunFiles.bind(api);
    vi.spyOn(api, "listRunFiles").mockImplementation(
      async (runId: string, directory?: string): Promise<FileListing> => {
        if (directory === "saved") {
          return {
            directory: "saved",
            entries: [
              {
                name: FIXTURE_XSS_NAME,
                kind: "file",
                size_bytes: 10,
                excluded: false,
              },
            ],
            total_files: 1,
            total_bytes: 10,
            missing: false,
          };
        }
        return originalList(runId, directory);
      },
    );
    const { container } = renderFiles(api);

    const rootTable = await screen.findByRole("table", {
      name: "Files in run folder",
    });
    fireEvent.click(
      within(rootTable).getByRole("button", { name: "Open folder saved" }),
    );
    const literal = await screen.findByText(FIXTURE_XSS_NAME);
    expect(literal.textContent).toBe(FIXTURE_XSS_NAME);
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    expect(
      (window as unknown as Record<string, unknown>).__multicrawler_xss,
    ).toBeUndefined();
  });
});
