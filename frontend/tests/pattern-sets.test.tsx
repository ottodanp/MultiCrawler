import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import {
  DUPLICATE_ROW_ERROR,
  mapPatternSetBackendError,
} from "@/features/patterns/PatternSetEditor";
import { REGEX_INLINE_CASE_HELP } from "@/features/patterns/PatternRow";
import { PatternSetList } from "@/features/patterns/PatternSetList";
import { RunOverview } from "@/features/runs/RunOverview";
import { PatternSetSelector } from "@/features/sites/PatternSetSelector";
import { SiteEditor } from "@/features/sites/SiteEditor";
import {
  FIXTURE_XSS_NAME,
  fixturePatternLiteral,
  fixturePatternRegex,
  fixturePatternSet,
  fixturePatternSetIds,
  fixtureRunIds,
  fixtureSiteDocs,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { PatternSet } from "@/lib/ipc/types";
import { useAppStore } from "@/lib/store/app-store";

function GatedPatternSetList() {
  const { state } = useAppStore();
  return state.loading ? <div>boot</div> : <PatternSetList />;
}

function renderAppAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

function patternRow(index: number) {
  return screen.getByRole("group", { name: `Pattern ${index}` });
}

async function openNewPatternSet() {
  fireEvent.click(screen.getByRole("button", { name: "New pattern set" }));
  expect(
    await screen.findByRole("heading", { name: "New pattern set" }),
  ).toBeTruthy();
}

describe("Pattern sets", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("lists saved sets, creates literal and regex rows with exact fields, and shows regex inline-flag help", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "savePatternSet");
    renderAppAt(api, "#/patterns");

    expect(
      await screen.findByRole("heading", { level: 1, name: "Pattern Sets" }),
    ).toBeTruthy();
    expect(
      await screen.findByRole("group", { name: fixturePatternSet.name }),
    ).toBeTruthy();

    await openNewPatternSet();
    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Secrets" },
    });

    const firstRow = patternRow(1);
    fireEvent.change(within(firstRow).getByLabelText("Pattern text"), {
      target: { value: "api_key" },
    });
    const literalCase = within(firstRow).getByRole("switch", {
      name: /Case sensitive/i,
    });
    expect(literalCase.getAttribute("aria-checked")).toBe("false");
    fireEvent.click(literalCase);
    await waitFor(() => {
      expect(literalCase.getAttribute("aria-checked")).toBe("true");
    });

    fireEvent.click(screen.getByRole("button", { name: "Add pattern" }));
    const secondRow = patternRow(2);
    fireEvent.click(
      within(
        within(secondRow).getByRole("group", { name: "Pattern 2 kind" }),
      ).getByRole("button", { name: "Regex" }),
    );
    expect(
      within(secondRow).queryByRole("switch", { name: /Case sensitive/i }),
    ).toBeNull();
    expect(
      within(secondRow).getByText(REGEX_INLINE_CASE_HELP),
    ).toBeTruthy();

    fireEvent.change(within(secondRow).getByLabelText("Pattern text"), {
      target: { value: "(?i)token=[a-z0-9]+" },
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Save pattern set" }),
    );

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toEqual({
      pattern_set_id: null,
      name: "Secrets",
      patterns: [
        { kind: "literal", pattern: "api_key", case_sensitive: true },
        {
          kind: "regex",
          pattern: "(?i)token=[a-z0-9]+",
          case_sensitive: false,
        },
      ],
    });

    expect(
      await screen.findByRole("group", { name: "Secrets" }),
    ).toBeTruthy();
    expect(
      screen.getByText('Pattern set "Secrets" saved.'),
    ).toBeTruthy();
  });

  it("edits an existing pattern set and sends its existing pattern_set_id", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "savePatternSet");
    renderAppAt(api, "#/patterns");

    const row = await screen.findByRole("group", {
      name: fixturePatternSet.name,
    });
    fireEvent.click(within(row).getByRole("button", { name: "Edit" }));
    expect(
      await screen.findByRole("heading", { name: "Edit pattern set" }),
    ).toBeTruthy();
    expect((screen.getByLabelText("Set name") as HTMLInputElement).value).toBe(
      fixturePatternSet.name,
    );
    expect(
      (
        within(patternRow(1)).getByLabelText("Pattern text") as HTMLInputElement
      ).value,
    ).toBe(fixturePatternLiteral.pattern);
    expect(
      (
        within(patternRow(2)).getByLabelText("Pattern text") as HTMLInputElement
      ).value,
    ).toBe(fixturePatternRegex.pattern);

    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Sensitive markers updated" },
    });
    fireEvent.change(within(patternRow(1)).getByLabelText("Pattern text"), {
      target: { value: "api_key_v2" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Save pattern set" }),
    );

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toEqual({
      pattern_set_id: fixturePatternSet.pattern_set_id,
      name: "Sensitive markers updated",
      patterns: [
        { kind: "literal", pattern: "api_key_v2", case_sensitive: false },
        {
          kind: "regex",
          pattern: fixturePatternRegex.pattern,
          case_sensitive: false,
        },
      ],
    });
    expect(
      await screen.findByRole("group", { name: "Sensitive markers updated" }),
    ).toBeTruthy();
  });

  it("ignores a stale mount list response after a local save", async () => {
    const api = new MockApi();
    let resolveStale!: (sets: PatternSet[]) => void;
    const stalePromise = new Promise<PatternSet[]>((resolve) => {
      resolveStale = resolve;
    });
    let callCount = 0;
    vi.spyOn(api, "listPatternSets").mockImplementation(() => {
      callCount += 1;
      if (callCount === 1) {
        return Promise.resolve([fixturePatternSet]);
      }
      return stalePromise;
    });
    renderAppAt(api, "#/patterns");
    await screen.findByRole("group", { name: fixturePatternSet.name });

    await openNewPatternSet();
    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Fresh set" },
    });
    fireEvent.change(within(patternRow(1)).getByLabelText("Pattern text"), {
      target: { value: "fresh-pattern" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Save pattern set" }),
    );
    expect(
      await screen.findByRole("group", { name: "Fresh set" }),
    ).toBeTruthy();

    await act(async () => {
      resolveStale([fixturePatternSet]);
    });
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(
      screen.getByRole("group", { name: "Fresh set" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("group", { name: fixturePatternSet.name }),
    ).toBeTruthy();
  });

  it("clears loading and shows the empty state when a pending mount fetch is invalidated by delete", async () => {
    const api = new MockApi();
    const disposable = await api.savePatternSet({
      pattern_set_id: null,
      name: "Disposable pending set",
      patterns: [
        { kind: "literal", pattern: "throwaway", case_sensitive: false },
      ],
    });
    let resolveStale!: (sets: PatternSet[]) => void;
    const stalePromise = new Promise<PatternSet[]>((resolve) => {
      resolveStale = resolve;
    });
    let callCount = 0;
    vi.spyOn(api, "listPatternSets").mockImplementation(() => {
      callCount += 1;
      if (callCount === 1) {
        return Promise.resolve([disposable]);
      }
      return stalePromise;
    });
    render(
      <Providers api={api}>
        <GatedPatternSetList />
      </Providers>,
    );

    const row = await screen.findByRole("group", {
      name: "Disposable pending set",
    });
    fireEvent.click(within(row).getByRole("button", { name: "Delete" }));
    fireEvent.click(
      await screen.findByRole("button", { name: "Delete pattern set" }),
    );
    await waitFor(() => {
      expect(
        screen.queryByRole("group", { name: "Disposable pending set" }),
      ).toBeNull();
    });
    expect(screen.getByText("No pattern sets saved yet.")).toBeTruthy();
    expect(screen.queryByText("Loading pattern sets…")).toBeNull();

    await act(async () => {
      resolveStale([disposable]);
    });
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(screen.getByText("No pattern sets saved yet.")).toBeTruthy();
    expect(screen.queryByText("Loading pattern sets…")).toBeNull();
  });

  it("recovers from a pattern list load failure with Retry", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listPatternSets")
      .mockRejectedValue(new Error("pattern list offline"));
    renderAppAt(api, "#/patterns");

    expect(await screen.findByText("pattern list offline")).toBeTruthy();
    expect(screen.getByText("Could not load pattern sets")).toBeTruthy();
    expect(
      screen.queryByRole("group", { name: fixturePatternSet.name }),
    ).toBeNull();

    listSpy.mockResolvedValue([fixturePatternSet]);
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByRole("group", { name: fixturePatternSet.name }),
    ).toBeTruthy();
    expect(screen.queryByText("pattern list offline")).toBeNull();
  });

  it("cancels back to the list without calling save_pattern_set", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "savePatternSet");
    renderAppAt(api, "#/patterns");
    await screen.findByRole("group", { name: fixturePatternSet.name });

    await openNewPatternSet();
    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Discard me" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    await waitFor(() => {
      expect(
        screen.queryByRole("heading", { name: "New pattern set" }),
      ).toBeNull();
    });
    expect(
      screen.getByRole("group", { name: fixturePatternSet.name }),
    ).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();
  });

  it("attaches a backend field error to the offending pattern row, keeps input, and clears it after a fix", async () => {
    const api = new MockApi();
    renderAppAt(api, "#/patterns");
    await screen.findByRole("group", { name: fixturePatternSet.name });
    await openNewPatternSet();

    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Lookaround set" },
    });
    fireEvent.change(
      within(patternRow(1)).getByLabelText("Pattern text"),
      { target: { value: "keep-me" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Add pattern" }));
    const badRow = patternRow(2);
    fireEvent.click(
      within(
        within(badRow).getByRole("group", { name: "Pattern 2 kind" }),
      ).getByRole("button", { name: "Regex" }),
    );
    fireEvent.change(within(badRow).getByLabelText("Pattern text"), {
      target: { value: "(?=x)" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save pattern set" }));

    expect(
      await within(patternRow(2)).findByText(/unsupported look-around/),
    ).toBeTruthy();
    expect(
      within(patternRow(1)).queryByText(/unsupported look-around/),
    ).toBeNull();
    expect(
      (within(patternRow(2)).getByLabelText("Pattern text") as HTMLInputElement)
        .value,
    ).toBe("(?=x)");
    expect(
      screen.getByRole("heading", { name: "New pattern set" }),
    ).toBeTruthy();

    fireEvent.change(within(patternRow(2)).getByLabelText("Pattern text"), {
      target: { value: "(?i)x" },
    });
    expect(
      within(patternRow(2)).queryByText(/unsupported look-around/),
    ).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Save pattern set" }));
    expect(
      await screen.findByRole("group", { name: "Lookaround set" }),
    ).toBeTruthy();
    expect(screen.queryByText(/unsupported look-around/)).toBeNull();
  });

  it("maps explicit patterns[index].pattern and patterns field errors onto rows", () => {
    const rows = [
      { id: "a", kind: "literal" as const, pattern: "alpha", case_sensitive: false },
      { id: "b", kind: "regex" as const, pattern: "(?=x)", case_sensitive: false },
    ];
    expect(
      mapPatternSetBackendError(
        { code: "invalid_regex", message: "bad row", field: "patterns[1].pattern" },
        rows,
      ),
    ).toEqual({ rows: { b: "bad row" }, formError: null });
    expect(
      mapPatternSetBackendError(
        { code: "invalid_regex", message: "bad row", field: "patterns[1]" },
        rows,
      ),
    ).toEqual({ rows: { b: "bad row" }, formError: null });
    expect(
      mapPatternSetBackendError(
        { code: "invalid_regex", message: "Pattern 2 is invalid", field: "patterns" },
        rows,
      ),
    ).toEqual({ rows: { b: "Pattern 2 is invalid" }, formError: null });
    expect(
      mapPatternSetBackendError(
        { code: "invalid_regex", message: "bad (?=x)", field: "patterns" },
        rows,
      ),
    ).toEqual({ rows: { b: "bad (?=x)" }, formError: null });
    expect(
      mapPatternSetBackendError(
        { code: "storage_error", message: "disk full", field: null },
        rows,
      ),
    ).toEqual({ rows: {}, formError: "disk full" });
  });

  it("keeps ambiguous multi-regex errors at patterns level without guessing a row", () => {
    const rows = [
      {
        id: "r1",
        kind: "regex" as const,
        pattern: "(?=a)",
        case_sensitive: false,
      },
      {
        id: "r2",
        kind: "regex" as const,
        pattern: "(?=b)",
        case_sensitive: false,
      },
    ];
    expect(
      mapPatternSetBackendError(
        {
          code: "invalid_regex",
          message: "Regex syntax is invalid",
          field: "patterns",
        },
        rows,
      ),
    ).toEqual({
      rows: {},
      patterns: "Regex syntax is invalid",
      formError: null,
    });
  });

  it("attaches a patterns[1].pattern backend error to the indexed row", async () => {
    const api = new MockApi();
    vi.spyOn(api, "savePatternSet").mockRejectedValueOnce({
      code: "invalid_regex",
      message: "Invalid regex on row 2",
      field: "patterns[1].pattern",
    });
    renderAppAt(api, "#/patterns");
    await screen.findByRole("group", { name: fixturePatternSet.name });
    await openNewPatternSet();

    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Indexed error" },
    });
    fireEvent.change(within(patternRow(1)).getByLabelText("Pattern text"), {
      target: { value: "ok" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add pattern" }));
    fireEvent.click(
      within(
        within(patternRow(2)).getByRole("group", { name: "Pattern 2 kind" }),
      ).getByRole("button", { name: "Regex" }),
    );
    fireEvent.change(within(patternRow(2)).getByLabelText("Pattern text"), {
      target: { value: "(?=bad)" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Save pattern set" }),
    );

    expect(
      await within(patternRow(2)).findByText("Invalid regex on row 2"),
    ).toBeTruthy();
    expect(
      within(patternRow(1)).queryByText("Invalid regex on row 2"),
    ).toBeNull();
    expect(
      (
        within(patternRow(2)).getByLabelText("Pattern text") as HTMLInputElement
      ).value,
    ).toBe("(?=bad)");
  });

  it("clears a stale duplicate error on a sibling row when the earlier duplicate is edited or removed", async () => {
    const api = new MockApi();
    renderAppAt(api, "#/patterns");
    await screen.findByRole("group", { name: fixturePatternSet.name });
    await openNewPatternSet();

    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Duplicate clear" },
    });
    fireEvent.change(within(patternRow(1)).getByLabelText("Pattern text"), {
      target: { value: "same" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add pattern" }));
    fireEvent.change(within(patternRow(2)).getByLabelText("Pattern text"), {
      target: { value: "same" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Save pattern set" }),
    );
    expect(
      await within(patternRow(2)).findByText(DUPLICATE_ROW_ERROR),
    ).toBeTruthy();

    fireEvent.change(within(patternRow(1)).getByLabelText("Pattern text"), {
      target: { value: "different" },
    });
    expect(
      within(patternRow(2)).queryByText(DUPLICATE_ROW_ERROR),
    ).toBeNull();

    fireEvent.change(within(patternRow(1)).getByLabelText("Pattern text"), {
      target: { value: "same" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Save pattern set" }),
    );
    expect(
      await within(patternRow(2)).findByText(DUPLICATE_ROW_ERROR),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Remove pattern 1" }));
    expect(screen.queryByText(DUPLICATE_ROW_ERROR)).toBeNull();
    expect(
      (within(patternRow(1)).getByLabelText("Pattern text") as HTMLInputElement)
        .value,
    ).toBe("same");
  });

  it("rejects empty name, zero patterns, empty pattern text, and duplicate rows before calling the API", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "savePatternSet");
    renderAppAt(api, "#/patterns");
    await screen.findByRole("group", { name: fixturePatternSet.name });
    await openNewPatternSet();

    fireEvent.click(screen.getByRole("button", { name: "Save pattern set" }));
    expect(await screen.findByText("Set name is required.")).toBeTruthy();
    expect(screen.getByText("Pattern text is required.")).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("Set name"), {
      target: { value: "Duplicates" },
    });
    fireEvent.change(
      within(patternRow(1)).getByLabelText("Pattern text"),
      { target: { value: "same-text" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Add pattern" }));
    fireEvent.change(
      within(patternRow(2)).getByLabelText("Pattern text"),
      { target: { value: "same-text" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Save pattern set" }));
    expect(await screen.findByText("Duplicate pattern row.")).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();

    fireEvent.click(
      screen.getByRole("button", { name: "Remove pattern 2" }),
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Remove pattern 1" }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Save pattern set" }));
    expect(await screen.findByText("Add at least one pattern.")).toBeTruthy();
    expect(saveSpy).not.toHaveBeenCalled();
  });

  it("deletes an unreferenced set after confirmation and keeps a referenced set with the backend message", async () => {
    const api = new MockApi();
    const disposable = await api.savePatternSet({
      pattern_set_id: null,
      name: "Disposable set",
      patterns: [
        {
          kind: "literal",
          pattern: "throwaway",
          case_sensitive: false,
        },
      ],
    });
    const deleteSpy = vi.spyOn(api, "deletePatternSet");
    renderAppAt(api, "#/patterns");

    const referencedRow = await screen.findByRole("group", {
      name: fixturePatternSet.name,
    });
    fireEvent.click(within(referencedRow).getByRole("button", { name: "Delete" }));
    expect(
      await screen.findByRole("heading", { name: "Delete pattern set" }),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "Delete pattern set" }),
      ).toBeNull();
    });
    expect(deleteSpy).not.toHaveBeenCalled();

    fireEvent.click(within(referencedRow).getByRole("button", { name: "Delete" }));
    fireEvent.click(
      await screen.findByRole("button", { name: "Delete pattern set" }),
    );
    expect(
      await screen.findByText("Pattern set is referenced by a saved site"),
    ).toBeTruthy();
    expect(deleteSpy).toHaveBeenCalledWith(fixturePatternSet.pattern_set_id);
    expect(
      screen.getByRole("group", { name: fixturePatternSet.name }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Delete pattern set" }),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: "Delete pattern set" }),
      ).toBeNull();
    });

    const disposableRow = screen.getByRole("group", {
      name: disposable.name,
    });
    fireEvent.click(within(disposableRow).getByRole("button", { name: "Delete" }));
    fireEvent.click(
      await screen.findByRole("button", { name: "Delete pattern set" }),
    );
    await waitFor(() => {
      expect(
        screen.queryByRole("group", { name: disposable.name }),
      ).toBeNull();
    });
    expect(deleteSpy).toHaveBeenLastCalledWith(disposable.pattern_set_id);
  });

  it("renders pattern text, names, and backend errors literally without HTML injection", async () => {
    const api = new MockApi();
    await api.savePatternSet({
      pattern_set_id: null,
      name: FIXTURE_XSS_NAME,
      patterns: [
        {
          kind: "literal",
          pattern: FIXTURE_XSS_NAME,
          case_sensitive: false,
        },
      ],
    });
    const { container } = renderAppAt(api, "#/patterns");

    const row = await screen.findByRole("group", { name: FIXTURE_XSS_NAME });
    expect(within(row).getAllByText(FIXTURE_XSS_NAME).length).toBeGreaterThan(0);
    fireEvent.click(within(row).getByRole("button", { name: "Edit" }));

    const input = (await within(patternRow(1)).findByDisplayValue(
      FIXTURE_XSS_NAME,
    )) as HTMLInputElement;
    expect(input.value).toBe(FIXTURE_XSS_NAME);
    expect((screen.getByLabelText("Set name") as HTMLInputElement).value).toBe(
      FIXTURE_XSS_NAME,
    );

    vi.spyOn(api, "savePatternSet").mockRejectedValueOnce({
      code: "invalid_regex",
      message: FIXTURE_XSS_NAME,
      field: "patterns",
    });
    fireEvent.click(screen.getByRole("button", { name: "Save pattern set" }));
    const errorNode = await within(patternRow(1)).findByText(FIXTURE_XSS_NAME);
    expect(errorNode.textContent).toBe(FIXTURE_XSS_NAME);

    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    expect(
      (window as unknown as Record<string, unknown>).__multicrawler_xss,
    ).toBeUndefined();
  });
});

describe("PatternSetSelector resilience", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  function renderSelector(
    api: MockApi,
    selectedIds: string[] = [],
    onChange = vi.fn(),
  ) {
    render(
      <Providers api={api}>
        <PatternSetSelector selectedIds={selectedIds} onChange={onChange} />
      </Providers>,
    );
    return { onChange };
  }

  it("shows a loading state until the pattern-set list resolves", async () => {
    const api = new MockApi();
    let resolveSets!: (sets: PatternSet[]) => void;
    const pending = new Promise<PatternSet[]>((resolve) => {
      resolveSets = resolve;
    });
    vi.spyOn(api, "listPatternSets").mockImplementation(() => pending);
    renderSelector(api, [fixturePatternSetIds.sensitive]);

    expect(screen.getByText("Loading pattern sets…")).toBeTruthy();
    expect(
      screen.queryByText(/No pattern sets saved yet/),
    ).toBeNull();
    expect(
      screen.getByText(
        `Selected pattern set IDs: ${fixturePatternSetIds.sensitive}`,
      ),
    ).toBeTruthy();
    expect(
      screen.queryByText(/not found in the saved library/),
    ).toBeNull();

    await act(async () => {
      resolveSets([fixturePatternSet]);
    });
    const group = await screen.findByRole("group", { name: "Pattern sets" });
    const chip = await within(group).findByRole("button", {
      name: fixturePatternSet.name,
    });
    expect(chip.getAttribute("aria-pressed")).toBe("true");
    expect(
      screen.getByText(
        `Selected pattern sets: ${fixturePatternSet.name}`,
      ),
    ).toBeTruthy();
    expect(
      screen.queryByText(/not found in the saved library/),
    ).toBeNull();
  });

  it("shows a load failure instead of an authoritative empty list and recovers on Retry", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listPatternSets")
      .mockRejectedValue(new Error("pattern backend offline"));
    renderSelector(api, [fixturePatternSetIds.sensitive]);

    expect(
      await screen.findByText("Could not load pattern sets"),
    ).toBeTruthy();
    expect(screen.getByText("pattern backend offline")).toBeTruthy();
    expect(
      screen.queryByText(/No pattern sets saved yet/),
    ).toBeNull();
    expect(
      screen.getByText(
        `Selected pattern set IDs: ${fixturePatternSetIds.sensitive}`,
      ),
    ).toBeTruthy();
    expect(
      screen.queryByText(/not found in the saved library/),
    ).toBeNull();

    listSpy.mockResolvedValue([fixturePatternSet]);
    fireEvent.click(
      screen.getByRole("button", { name: "Retry pattern sets" }),
    );
    const group = await screen.findByRole("group", { name: "Pattern sets" });
    const chip = await within(group).findByRole("button", {
      name: fixturePatternSet.name,
    });
    expect(chip.getAttribute("aria-pressed")).toBe("true");
    expect(
      screen.getByText(
        `Selected pattern sets: ${fixturePatternSet.name}`,
      ),
    ).toBeTruthy();
    expect(screen.queryByText("pattern backend offline")).toBeNull();
  });

  it("shows unresolved selected IDs explicitly instead of claiming none are selected", async () => {
    const api = new MockApi();
    renderSelector(api, [
      fixturePatternSetIds.sensitive,
      "missing-pattern-set-id",
    ]);

    const group = await screen.findByRole("group", { name: "Pattern sets" });
    const chip = await within(group).findByRole("button", {
      name: fixturePatternSet.name,
    });
    expect(chip.getAttribute("aria-pressed")).toBe("true");
    expect(
      screen.getByText(
        `Selected pattern sets: ${fixturePatternSet.name}, missing-pattern-set-id`,
      ),
    ).toBeTruthy();
    expect(
      screen.getByText(/Pattern set IDs not found in the saved library:/)
        .textContent,
    ).toContain("missing-pattern-set-id");
    expect(screen.queryByText(/No pattern sets selected/)).toBeNull();
  });
});

describe("Site PatternSetSelector and run snapshot", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("selects pattern-set chips, saves pattern_set_ids, and displays selected set names", async () => {
    const api = new MockApi();
    const saveSpy = vi.spyOn(api, "saveSite");
    render(
      <Providers api={api}>
        <SiteEditor siteId={null} navigate={vi.fn()} />
      </Providers>,
    );

    const group = await screen.findByRole("group", { name: "Pattern sets" });
    const chip = await within(group).findByRole("button", {
      name: fixturePatternSet.name,
    });
    expect(chip.getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(chip);
    await waitFor(() => {
      expect(chip.getAttribute("aria-pressed")).toBe("true");
    });
    expect(
      screen.getByText(
        `Selected pattern sets: ${fixturePatternSet.name}`,
      ),
    ).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Site name"), {
      target: { value: "Pattern site" },
    });
    fireEvent.change(screen.getByLabelText("Root URL"), {
      target: { value: "https://patterns.example.test/" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.calls[0]?.[0]).toMatchObject({
      pattern_set_ids: [fixturePatternSetIds.sensitive],
    });
    expect(
      await screen.findByText(
        `Selected pattern sets: ${fixturePatternSet.name}`,
      ),
    ).toBeTruthy();
  });

  it("preserves selected pattern sets when editing a saved site", async () => {
    const api = new MockApi();
    render(
      <Providers api={api}>
        <SiteEditor siteId={fixtureSiteDocs.site_id} navigate={vi.fn()} />
      </Providers>,
    );

    const group = await screen.findByRole("group", { name: "Pattern sets" });
    const chip = await within(group).findByRole("button", {
      name: fixturePatternSet.name,
    });
    await waitFor(() => {
      expect(chip.getAttribute("aria-pressed")).toBe("true");
    });
    expect(
      screen.getByText(`Selected pattern sets: ${fixturePatternSet.name}`),
    ).toBeTruthy();
  });

  it("keeps the run snapshot's resolved pattern set names after the set is edited later", async () => {
    const api = new MockApi();
    const edited: PatternSet = await api.savePatternSet({
      pattern_set_id: fixturePatternSet.pattern_set_id,
      name: "Renamed after run",
      patterns: [
        { kind: "literal", pattern: "later-edit", case_sensitive: false },
      ],
    });
    expect(edited.name).toBe("Renamed after run");

    render(
      <Providers api={api}>
        <RunOverview runId={fixtureRunIds.primary} navigate={vi.fn()} />
      </Providers>,
    );

    expect(await screen.findByText(fixturePatternSet.name)).toBeTruthy();
    expect(screen.queryByText("Renamed after run")).toBeNull();
  });
});
