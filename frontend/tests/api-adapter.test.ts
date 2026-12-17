import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppEvent } from "@/lib/ipc/types";

const tauri = vi.hoisted(() => {
  type Handler = (event: unknown) => void;
  type ChannelLike = { id: number; onmessage: Handler };
  const invoke = vi.fn();
  const channels: ChannelLike[] = [];
  class Channel<T> {
    id: number;
    onmessage: (response: T) => void = () => undefined;
    constructor(onmessage?: (response: T) => void) {
      this.id = channels.length + 1;
      if (onmessage) {
        this.onmessage = onmessage;
      }
      channels.push(this as unknown as ChannelLike);
    }
  }
  return { invoke, channels, Channel };
});

vi.mock("@tauri-apps/api/core", () => ({
  invoke: tauri.invoke,
  Channel: tauri.Channel,
}));

import { API_METHODS, COMMAND_NAMES } from "@/lib/ipc/api";
import {
  FIXTURE_UPDATED_AT,
  FIXTURE_XSS_NAME,
  fixtureAppInfo,
  fixtureAppSettings,
  fixtureBatchIds,
  fixtureBatchSummary,
  fixtureEvents,
  fixtureLinkPage,
  fixtureLogPage,
  fixtureMatchPage,
  fixtureOutputRootChoice,
  fixturePatternSet,
  fixturePatternSetInput,
  fixturePendingVerification,
  fixtureRunConfigSnapshot,
  fixtureRunIds,
  fixtureRunProgress,
  fixtureRunSummary,
  fixtureSessionStatus,
  fixtureSiteDocs,
  fixtureSiteIds,
  fixtureSiteInput,
  fixtureSiteXss,
  fixtureSubdomainBlog,
  fixtureSubdomainList,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import { TauriApi } from "@/lib/ipc/tauri-api";

describe("TauriApi", () => {
  beforeEach(() => {
    tauri.invoke.mockReset();
    tauri.invoke.mockResolvedValue(null);
    tauri.channels.length = 0;
  });

  it("passes exact contract command names and snake_case arguments to invoke", async () => {
    const api = new TauriApi();
    const seenCommands = new Set<string>();

    async function expectInvoke(
      call: () => Promise<unknown>,
      command: string,
      args: Record<string, unknown>,
    ) {
      tauri.invoke.mockClear();
      await call();
      expect(tauri.invoke).toHaveBeenCalledTimes(1);
      expect(tauri.invoke).toHaveBeenCalledWith(command, args);
      for (const key of Object.keys(args)) {
        expect(key, `${command} argument ${key} is snake_case`).toMatch(
          /^[a-z0-9_]+$/,
        );
      }
      seenCommands.add(command);
    }

    await expectInvoke(() => api.getAppInfo(), "get_app_info", {});
    await expectInvoke(() => api.listSites(), "list_sites", {});
    await expectInvoke(
      () => api.saveSite(fixtureSiteInput),
      "save_site",
      { ...fixtureSiteInput },
    );
    await expectInvoke(
      () => api.deleteSite("site-1"),
      "delete_site",
      { site_id: "site-1" },
    );
    await expectInvoke(
      () => api.startRun({ site_id: "site-1" }),
      "start_run",
      { site_id: "site-1" },
    );
    await expectInvoke(
      () =>
        api.startRun({
          site_id: "site-1",
          per_site_concurrency: 6,
          global_concurrency: 10,
          output_root: "C:\\Output",
        }),
      "start_run",
      {
        site_id: "site-1",
        per_site_concurrency: 6,
        global_concurrency: 10,
        output_root: "C:\\Output",
      },
    );
    await expectInvoke(
      () => api.getRun("run-1"),
      "get_run",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.getRunConfig("run-1"),
      "get_run_config",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.openRunFolder("run-1"),
      "open_run_folder",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.openRunFolder("run-1", "logs"),
      "open_run_folder",
      { run_id: "run-1", subpath: "logs" },
    );
    await expectInvoke(
      () => api.getAppSettings(),
      "get_app_settings",
      {},
    );
    await expectInvoke(
      () => api.listRunLogs("run-1"),
      "list_run_logs",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.listRunLogs("run-1", { cursor: "c1", limit: 25 }),
      "list_run_logs",
      { run_id: "run-1", cursor: "c1", limit: 25 },
    );
    await expectInvoke(
      () => api.listRunSubdomains("run-1"),
      "list_run_subdomains",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.excludeSubdomain("run-1", "blog.example.test"),
      "exclude_subdomain",
      { run_id: "run-1", host: "blog.example.test" },
    );
    await expectInvoke(
      () => api.listRunLinks("run-1", { classification: "internal" }),
      "list_run_links",
      { run_id: "run-1", classification: "internal" },
    );
    await expectInvoke(
      () =>
        api.listRunLinks("run-1", {
          classification: "excluded",
          search: "guide",
          cursor: "c2",
          limit: 10,
        }),
      "list_run_links",
      {
        run_id: "run-1",
        classification: "excluded",
        search: "guide",
        cursor: "c2",
        limit: 10,
      },
    );
    await expectInvoke(
      () => api.cancelRun("run-1"),
      "cancel_run",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.listPatternSets(),
      "list_pattern_sets",
      {},
    );
    await expectInvoke(
      () => api.savePatternSet(fixturePatternSetInput),
      "save_pattern_set",
      { ...fixturePatternSetInput },
    );
    await expectInvoke(
      () => api.deletePatternSet("pattern-1"),
      "delete_pattern_set",
      { pattern_set_id: "pattern-1" },
    );
    await expectInvoke(
      () => api.listRunMatches("run-1"),
      "list_run_matches",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () =>
        api.listRunMatches("run-1", {
          pattern_set: "Sensitive markers",
          search: "api",
          cursor: "c3",
          limit: 20,
        }),
      "list_run_matches",
      {
        run_id: "run-1",
        pattern_set: "Sensitive markers",
        search: "api",
        cursor: "c3",
        limit: 20,
      },
    );
    await expectInvoke(
      () => api.listRunFiles("run-1"),
      "list_run_files",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.listRunFiles("run-1", "saved"),
      "list_run_files",
      { run_id: "run-1", directory: "saved" },
    );
    await expectInvoke(
      () => api.startBatch({ site_ids: ["a", "b"] }),
      "start_batch",
      { site_ids: ["a", "b"] },
    );
    await expectInvoke(
      () =>
        api.startBatch({
          site_ids: ["a"],
          global_concurrency: 12,
          output_root: "D:\\Runs",
        }),
      "start_batch",
      {
        site_ids: ["a"],
        global_concurrency: 12,
        output_root: "D:\\Runs",
      },
    );
    await expectInvoke(
      () => api.getBatch("batch-1"),
      "get_batch",
      { batch_id: "batch-1" },
    );
    await expectInvoke(
      () => api.pauseRun("run-1"),
      "pause_run",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.resumeRun("run-1"),
      "resume_run",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.beginVerification("run-1"),
      "begin_verification",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.completeVerification("run-1"),
      "complete_verification",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.skipVerification("run-1"),
      "skip_verification",
      { run_id: "run-1" },
    );
    await expectInvoke(
      () => api.setCookieHeader("site-1", "session=abc"),
      "set_cookie_header",
      { site_id: "site-1", cookie_header: "session=abc" },
    );
    await expectInvoke(
      () => api.clearCookieHeader("site-1"),
      "clear_cookie_header",
      { site_id: "site-1" },
    );
    await expectInvoke(
      () => api.getSessionStatus("site-1"),
      "get_session_status",
      { site_id: "site-1" },
    );
    await expectInvoke(() => api.listRuns(), "list_runs", {});
    await expectInvoke(
      () =>
        api.listRuns({
          state: "completed",
          host: "example.test",
          cursor: "c4",
          limit: 30,
        }),
      "list_runs",
      {
        state: "completed",
        host: "example.test",
        cursor: "c4",
        limit: 30,
      },
    );
    await expectInvoke(
      () => api.saveAppSettings(fixtureAppSettings),
      "save_app_settings",
      { ...fixtureAppSettings },
    );
    await expectInvoke(
      () => api.pickOutputRoot(),
      "pick_output_root",
      {},
    );

    expect([...seenCommands].sort()).toEqual(
      COMMAND_NAMES.filter((name) => name !== "subscribe_events").sort(),
    );
  });

  it("subscribes through one Channel, forwards payloads in order, and replaces on resubscribe", async () => {
    const api = new TauriApi();
    const firstEvents: AppEvent[] = [];
    const stopFirst = await api.subscribeEvents((event) => {
      firstEvents.push(event);
    });

    expect(tauri.invoke).toHaveBeenCalledTimes(1);
    expect(tauri.invoke).toHaveBeenCalledWith("subscribe_events", {
      channel: expect.any(tauri.Channel),
    });
    expect(tauri.channels).toHaveLength(1);
    const firstChannel = tauri.channels[0];

    firstChannel.onmessage(fixtureEvents[0]);
    firstChannel.onmessage(fixtureEvents[1]);
    expect(firstEvents).toEqual([fixtureEvents[0], fixtureEvents[1]]);

    const secondEvents: AppEvent[] = [];
    await api.subscribeEvents((event) => {
      secondEvents.push(event);
    });
    expect(tauri.channels).toHaveLength(2);
    const secondChannel = tauri.channels[1];

    // The previous channel no longer reaches either handler.
    firstChannel.onmessage(fixtureEvents[2]);
    expect(firstEvents).toHaveLength(2);
    expect(secondEvents).toHaveLength(0);

    secondChannel.onmessage(fixtureEvents[2]);
    secondChannel.onmessage(fixtureEvents[3]);
    expect(firstEvents).toHaveLength(2);
    expect(secondEvents).toEqual([fixtureEvents[2], fixtureEvents[3]]);

    // A stale unsubscribe from the replaced subscription leaves the new one intact.
    stopFirst();
    secondChannel.onmessage(fixtureEvents[4]);
    expect(secondEvents).toEqual([
      fixtureEvents[2],
      fixtureEvents[3],
      fixtureEvents[4],
    ]);
  });

  it("keeps the old channel delivering until the replacement subscription is accepted", async () => {
    const api = new TauriApi();
    const firstEvents: AppEvent[] = [];
    const secondEvents: AppEvent[] = [];
    await api.subscribeEvents((event) => {
      firstEvents.push(event);
    });
    const firstChannel = tauri.channels[0];

    let resolveSubscribe!: (value: null) => void;
    tauri.invoke.mockImplementationOnce(
      () =>
        new Promise<null>((resolve) => {
          resolveSubscribe = resolve;
        }),
    );
    const pending = api.subscribeEvents((event) => {
      secondEvents.push(event);
    });
    const secondChannel = tauri.channels[1];

    // During the handshake both channels forward: no event-drop gap.
    firstChannel.onmessage(fixtureEvents[0]);
    secondChannel.onmessage(fixtureEvents[0]);
    expect(firstEvents).toEqual([fixtureEvents[0]]);
    expect(secondEvents).toEqual([fixtureEvents[0]]);

    resolveSubscribe(null);
    const stopSecond = await pending;

    firstChannel.onmessage(fixtureEvents[1]);
    expect(firstEvents).toEqual([fixtureEvents[0]]);
    secondChannel.onmessage(fixtureEvents[1]);
    expect(secondEvents).toEqual([fixtureEvents[0], fixtureEvents[1]]);

    stopSecond();
    secondChannel.onmessage(fixtureEvents[2]);
    expect(secondEvents).toEqual([fixtureEvents[0], fixtureEvents[1]]);
  });

  it("surfaces subscribe failures and keeps the previous subscription alive", async () => {
    const api = new TauriApi();
    const firstEvents: AppEvent[] = [];
    const secondEvents: AppEvent[] = [];
    await api.subscribeEvents((event) => {
      firstEvents.push(event);
    });
    const firstChannel = tauri.channels[0];

    tauri.invoke.mockRejectedValueOnce("Command subscribe_events not found");
    await expect(
      api.subscribeEvents((event) => {
        secondEvents.push(event);
      }),
    ).rejects.toBe("Command subscribe_events not found");

    // The failed channel is inert and the original channel still delivers.
    tauri.channels[1].onmessage(fixtureEvents[0]);
    expect(secondEvents).toEqual([]);
    firstChannel.onmessage(fixtureEvents[0]);
    expect(firstEvents).toEqual([fixtureEvents[0]]);
  });

  it("stops an earlier concurrently accepted channel when a newer subscribe succeeds", async () => {
    const api = new TauriApi();
    const firstEvents: AppEvent[] = [];
    const secondEvents: AppEvent[] = [];
    let resolveFirst!: (value: null) => void;
    let resolveSecond!: (value: null) => void;
    tauri.invoke.mockImplementationOnce(
      () =>
        new Promise<null>((resolve) => {
          resolveFirst = resolve;
        }),
    );
    const pendingFirst = api.subscribeEvents((event) => {
      firstEvents.push(event);
    });
    tauri.invoke.mockImplementationOnce(
      () =>
        new Promise<null>((resolve) => {
          resolveSecond = resolve;
        }),
    );
    const pendingSecond = api.subscribeEvents((event) => {
      secondEvents.push(event);
    });
    const firstChannel = tauri.channels[0];
    const secondChannel = tauri.channels[1];

    resolveFirst(null);
    await pendingFirst;
    resolveSecond(null);
    const stopSecond = await pendingSecond;

    firstChannel.onmessage(fixtureEvents[0]);
    expect(firstEvents).toEqual([]);
    secondChannel.onmessage(fixtureEvents[0]);
    expect(secondEvents).toEqual([fixtureEvents[0]]);
    stopSecond();
  });

  it("keeps an earlier in-flight subscribe active when a newer subscribe fails", async () => {
    const api = new TauriApi();
    const firstEvents: AppEvent[] = [];
    const failedEvents: AppEvent[] = [];
    let resolveFirst!: (value: null) => void;
    tauri.invoke.mockImplementationOnce(
      () =>
        new Promise<null>((resolve) => {
          resolveFirst = resolve;
        }),
    );
    const pendingFirst = api.subscribeEvents((event) => {
      firstEvents.push(event);
    });
    tauri.invoke.mockRejectedValueOnce("Command subscribe_events not found");
    await expect(
      api.subscribeEvents((event) => {
        failedEvents.push(event);
      }),
    ).rejects.toBe("Command subscribe_events not found");

    resolveFirst(null);
    const stopFirst = await pendingFirst;
    tauri.channels[0].onmessage(fixtureEvents[0]);
    tauri.channels[1].onmessage(fixtureEvents[0]);
    expect(firstEvents).toEqual([fixtureEvents[0]]);
    expect(failedEvents).toEqual([]);
    stopFirst();
  });

  it("stops forwarding after the active subscription unsubscribes", async () => {
    const api = new TauriApi();
    const events: AppEvent[] = [];
    const stop = await api.subscribeEvents((event) => {
      events.push(event);
    });
    const channel = tauri.channels[0];

    channel.onmessage(fixtureEvents[0]);
    stop();
    channel.onmessage(fixtureEvents[1]);
    expect(events).toEqual([fixtureEvents[0]]);

    // stop() twice is harmless and a fresh subscribe still works.
    stop();
    await api.subscribeEvents((event) => {
      events.push(event);
    });
    tauri.channels[1].onmessage(fixtureEvents[2]);
    expect(events).toEqual([fixtureEvents[0], fixtureEvents[2]]);
  });
});

describe("MockApi", () => {
  it("implements every MultiCrawlerApi method", () => {
    const api = new MockApi() as unknown as Record<string, unknown>;
    for (const method of API_METHODS) {
      expect(typeof api[method], method).toBe("function");
    }
  });

  it("returns deterministic typed fixtures for read commands", async () => {
    const first = new MockApi();
    const second = new MockApi();

    expect(await first.getAppInfo()).toEqual(fixtureAppInfo);
    expect(await first.getAppSettings()).toEqual(fixtureAppSettings);
    expect(await first.listPatternSets()).toEqual([fixturePatternSet]);
    expect(await first.listSites()).toEqual([fixtureSiteDocs, fixtureSiteXss]);
    expect(await first.getRun(fixtureRunIds.primary)).toEqual(fixtureRunSummary);
    expect(await first.getRunConfig(fixtureRunIds.primary)).toEqual(
      fixtureRunConfigSnapshot,
    );
    expect(await first.listRunLogs(fixtureRunIds.primary)).toEqual(fixtureLogPage);
    expect(await first.listRunSubdomains(fixtureRunIds.primary)).toEqual(
      fixtureSubdomainList,
    );
    expect(
      await first.listRunLinks(fixtureRunIds.primary, {
        classification: "internal",
      }),
    ).toEqual(fixtureLinkPage);
    expect(await first.listRunMatches(fixtureRunIds.primary)).toEqual(
      fixtureMatchPage,
    );
    expect(await first.getBatch(fixtureBatchIds.primary)).toEqual(
      fixtureBatchSummary,
    );
    expect(await first.getSessionStatus(fixtureSiteIds.docs)).toEqual(
      fixtureSessionStatus,
    );
    expect(await first.pickOutputRoot()).toEqual(fixtureOutputRootChoice);

    expect(await second.listSites()).toEqual(await first.listSites());
    expect(await second.listRuns()).toEqual(await first.listRuns());
    expect(await first.listRunFiles(fixtureRunIds.primary, "saved")).toMatchObject({
      directory: "saved",
      missing: false,
    });
    expect(await first.listRunFiles(fixtureRunIds.primary, "saved/unknown")).toMatchObject({
      missing: true,
    });
  });

  it("emits deterministic AppEvent sequences through its subscription", async () => {
    const api = new MockApi();
    const received: AppEvent[] = [];
    const unsubscribe = await api.subscribeEvents((event) => {
      received.push(event);
    });
    api.replayFixtureEvents();
    expect(received).toEqual(fixtureEvents);

    api.emit(fixtureEvents[0]);
    expect(received).toHaveLength(fixtureEvents.length + 1);
    expect(received.at(-1)).toEqual(fixtureEvents[0]);

    unsubscribe();
    api.replayFixtureEvents();
    expect(received).toHaveLength(fixtureEvents.length + 1);

    const other = new MockApi();
    const otherReceived: AppEvent[] = [];
    await other.subscribeEvents((event) => {
      otherReceived.push(event);
    });
    other.emitSequence(fixtureEvents);
    expect(otherReceived).toEqual(received.slice(0, fixtureEvents.length));
  });

  it("withholds excluded-host matches, lists nested files, and includes the offending regex in pattern errors", async () => {
    const api = new MockApi();
    const matches = await api.listRunMatches(fixtureRunIds.primary);
    expect(matches.items.some((row) => row.host === "blog.example.test")).toBe(
      true,
    );
    await api.excludeSubdomain(fixtureRunIds.primary, "blog.example.test");
    const filtered = await api.listRunMatches(fixtureRunIds.primary);
    expect(
      filtered.items.some((row) => row.host === "blog.example.test"),
    ).toBe(false);

    const nested = await api.listRunFiles(fixtureRunIds.primary, "saved/assets");
    expect(nested).toMatchObject({
      directory: "saved/assets",
      missing: false,
      total_files: 1,
      total_bytes: 1024,
    });
    expect(nested.entries[0]?.name).toBe("app.js");
    const saved = await api.listRunFiles(fixtureRunIds.primary, "saved");
    expect(saved.entries.some((entry) => entry.excluded)).toBe(true);

    await expect(
      api.savePatternSet({
        pattern_set_id: null,
        name: "Lookaround",
        patterns: [
          { kind: "regex", pattern: "(?=look)", case_sensitive: false },
        ],
      }),
    ).rejects.toMatchObject({
      code: "invalid_regex",
      field: "patterns",
      message: expect.stringContaining("(?=look)"),
    });
  });

  it("keeps run snapshots and match state per-run and validates site pattern-set references", async () => {
    const api = new MockApi();
    const started = await api.startRun({ site_id: fixtureSiteDocs.site_id });
    const completedId = fixtureRunIds.completed;
    const originalCompleted = await api.getRunConfig(completedId);
    expect(originalCompleted.pattern_sets[0]?.name).toBe(fixturePatternSet.name);

    await api.savePatternSet({
      pattern_set_id: fixturePatternSet.pattern_set_id,
      name: "Edited after run",
      patterns: [
        { kind: "literal", pattern: "edited-later", case_sensitive: false },
      ],
    });
    const siteEdit = {
      site_id: fixtureSiteDocs.site_id,
      name: "Edited site",
      root_url: fixtureSiteDocs.root_url,
      per_site_concurrency: fixtureSiteDocs.per_site_concurrency,
      request_delay_ms: fixtureSiteDocs.request_delay_ms,
      max_depth: fixtureSiteDocs.max_depth,
      max_pages: fixtureSiteDocs.max_pages,
      url_include_patterns: fixtureSiteDocs.url_include_patterns,
      url_exclude_patterns: fixtureSiteDocs.url_exclude_patterns,
      respect_robots_txt: fixtureSiteDocs.respect_robots_txt,
      js_mode: "never" as const,
      save_raw_responses: true,
      mirror_site: true,
      browser_fallback_enabled: fixtureSiteDocs.browser_fallback_enabled,
      pattern_set_ids: fixtureSiteDocs.pattern_set_ids,
    };
    await api.saveSite(siteEdit);

    for (const runId of [
      started.run.run_id,
      fixtureRunIds.primary,
      completedId,
    ]) {
      const config = await api.getRunConfig(runId);
      expect(config.pattern_sets.map((set) => set.name)).toEqual([
        fixturePatternSet.name,
      ]);
      expect(config.js_mode).toBe("auto");
      expect(config.save_raw_responses).toBe(false);
      expect(config.mirror_site).toBe(false);
    }

    const primaryBefore = await api.listRunMatches(fixtureRunIds.primary);
    const completedBefore = await api.listRunMatches(completedId);
    expect(
      primaryBefore.items.some((row) => row.host === "blog.example.test"),
    ).toBe(true);
    expect(
      completedBefore.items.some((row) => row.host === "blog.example.test"),
    ).toBe(true);
    await api.excludeSubdomain(fixtureRunIds.primary, "blog.example.test");
    expect(
      (await api.listRunMatches(fixtureRunIds.primary)).items.some(
        (row) => row.host === "blog.example.test",
      ),
    ).toBe(false);
    expect(
      (await api.listRunMatches(completedId)).items.some(
        (row) => row.host === "blog.example.test",
      ),
    ).toBe(true);

    const emptyRun = await api.startRun({ site_id: fixtureSiteIds.xss });
    const emptyMatches = await api.listRunMatches(emptyRun.run.run_id);
    expect(emptyMatches.items).toEqual([]);
    expect(emptyMatches.coverage.pages_scanned).toBe(0);

    await expect(
      api.saveSite({
        ...siteEdit,
        pattern_set_ids: [
          fixturePatternSet.pattern_set_id,
          fixturePatternSet.pattern_set_id,
        ],
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      field: "pattern_set_ids",
    });
    await expect(
      api.saveSite({
        ...siteEdit,
        pattern_set_ids: ["missing-pattern-set"],
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      field: "pattern_set_ids",
    });
  });

  it("uses first 8 run-id characters in MockApi run directories and enum scopes", async () => {
    const api = new MockApi();
    const started = await api.startRun({ site_id: fixtureSiteIds.xss });
    expect(started.run.output_dir).toMatch(
      new RegExp(`_${started.run.run_id.slice(0, 8)}$`),
    );
    expect(started.run.output_dir).not.toMatch(
      new RegExp(`_${started.run.run_id.slice(-8)}$`),
    );
    const config = await api.getRunConfig(started.run.run_id);
    expect(config.scope).toBe("registrable_domain");

    const localSite = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      name: "Localhost site",
      root_url: "http://localhost:8123/",
    });
    const localRun = await api.startRun({ site_id: localSite.site_id });
    expect((await api.getRunConfig(localRun.run.run_id)).scope).toBe(
      "host_exact",
    );
  });

  it("covers state-changing commands with typed fixture data", async () => {
    const api = new MockApi();

    // Sites: save, start a run for the new domain, and delete an unused site.
    const savedSite = await api.saveSite({
      ...fixtureSiteInput,
      root_url: "https://alpha.alpha.test/",
      name: "Alpha fixture",
    });
    expect(savedSite.site_id).not.toBeNull();
    expect(savedSite.registrable_domain).toBe("alpha.test");
    const runStart = await api.startRun({
      site_id: savedSite.site_id,
      per_site_concurrency: 2,
    });
    expect(runStart.batch_id).toBeTruthy();
    expect(runStart.run.state).toBe("queued");
    await expect(api.openRunFolder(runStart.run.run_id, "links")).resolves.toBeNull();
    await expect(api.openRunFolder(runStart.run.run_id, "..")).rejects.toMatchObject({
      field: "subpath",
    });

    const disposable = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      root_url: "https://disposable.disposable.test/",
      name: "Disposable",
    });
    await expect(api.deleteSite(disposable.site_id)).resolves.toBeNull();
    await expect(api.deleteSite(savedSite.site_id)).rejects.toMatchObject({
      code: "site_in_use",
    });

    // Batch launch with two fresh domains.
    const beta = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      root_url: "https://beta.beta.test/",
      name: "Beta fixture",
    });
    const gamma = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      root_url: "https://gamma.gamma.test/",
      name: "Gamma fixture",
    });
    const batch = await api.startBatch({
      site_ids: [beta.site_id, gamma.site_id],
      global_concurrency: 12,
    });
    expect(batch.runs).toHaveLength(2);
    expect((await api.getBatch(batch.batch_id)).total_runs).toBe(2);
    expect((await api.getAppSettings()).global_concurrency).toBe(12);

    // Run controls and verification.
    const paused = await api.pauseRun(runStart.run.run_id);
    expect(paused.state).toBe("paused");
    expect(paused.pause_reason).toBe("user");
    const resumed = await api.resumeRun(runStart.run.run_id);
    expect(resumed.state).toBe("running");
    api.emitVerificationRequired(runStart.run.run_id);
    await expect(api.beginVerification(runStart.run.run_id)).resolves.toBeNull();
    expect((await api.getRun(runStart.run.run_id)).pending_verification).toEqual(
      fixturePendingVerification,
    );
    await expect(api.completeVerification(runStart.run.run_id)).resolves.toBeNull();
    expect((await api.getRun(runStart.run.run_id)).pending_verification).toBeNull();
    api.emitVerificationRequired(runStart.run.run_id);
    await expect(api.beginVerification(runStart.run.run_id)).resolves.toBeNull();
    await expect(api.skipVerification(runStart.run.run_id)).resolves.toBeNull();
    expect((await api.getRun(runStart.run.run_id)).pending_verification).toBeNull();
    expect((await api.getRun(runStart.run.run_id)).state).toBe("running");

    // Subdomain exclusion.
    const excluded = await api.excludeSubdomain(
      fixtureRunIds.primary,
      fixtureSubdomainBlog.host,
    );
    expect(excluded.excluded_at).not.toBeNull();
    const subdomains = await api.listRunSubdomains(fixtureRunIds.primary);
    expect(subdomains.excluded.map((record) => record.host)).toContain(
      fixtureSubdomainBlog.host,
    );
    await expect(
      api.excludeSubdomain(fixtureRunIds.primary, "docs.example.test"),
    ).rejects.toMatchObject({ code: "root_host" });

    // Links, matches, files, logs.
    const externalLinks = await api.listRunLinks(fixtureRunIds.primary, {
      classification: "external",
    });
    expect(externalLinks.items[0]?.kind).toBe("link");
    const excludedLinks = await api.listRunLinks(fixtureRunIds.primary, {
      classification: "excluded",
    });
    expect(excludedLinks.items[0]?.exclusion_reason).toBe("source_host_excluded");
    expect(
      (await api.listRunMatches(fixtureRunIds.primary, { search: "api_key" })).items,
    ).toHaveLength(1);
    expect((await api.listRunFiles(fixtureRunIds.primary)).entries).toHaveLength(2);
    expect(await api.listRunLogs(fixtureRunIds.primary)).toEqual(fixtureLogPage);
    const olderLogs = await api.listRunLogs(fixtureRunIds.primary, {
      cursor: fixtureLogPage.next_cursor ?? undefined,
    });
    expect(olderLogs.items.map((entry) => entry.seq)).toEqual([1, 2]);
    expect(olderLogs.next_cursor).toBeNull();

    // Pattern sets: save a new unreferenced set and delete it.
    const newSet = await api.savePatternSet({
      pattern_set_id: null,
      name: "XSS fixture set",
      patterns: [
        {
          kind: "literal",
          pattern: FIXTURE_XSS_NAME,
          case_sensitive: false,
        },
      ],
    });
    expect(newSet.pattern_set_id).not.toBeNull();
    await expect(api.deletePatternSet(newSet.pattern_set_id)).resolves.toBeNull();
    await expect(
      api.deletePatternSet(fixturePatternSet.pattern_set_id),
    ).rejects.toMatchObject({ code: "pattern_set_in_use" });
    await expect(
      api.savePatternSet({
        pattern_set_id: null,
        name: "Invalid regex",
        patterns: [{ kind: "regex", pattern: "(?=lookaround)", case_sensitive: false }],
      }),
    ).rejects.toMatchObject({ field: "patterns" });

    // Sessions.
    const stored = await api.setCookieHeader(fixtureSiteIds.xss, "session=abc");
    expect(stored.cookie_header_present).toBe(true);
    expect(stored.cookie_header_length).toBe("session=abc".length);
    expect(JSON.stringify(stored)).not.toContain("abc");
    await expect(
      api.setCookieHeader(fixtureSiteIds.xss, "bad\r\nvalue"),
    ).rejects.toMatchObject({ field: "cookie_header" });
    const cleared = await api.clearCookieHeader(fixtureSiteIds.xss);
    expect(cleared.cookie_header_present).toBe(false);

    // Settings, runs list, and cancellation.
    const savedSettings = await api.saveAppSettings({
      output_root: "C:\\Users\\demo\\Documents\\MultiCrawler",
      global_concurrency: 8,
    });
    expect(savedSettings.global_concurrency).toBe(8);
    expect((await api.listRuns({ state: "completed" })).items.length).toBeGreaterThan(0);
    const cancelled = await api.cancelRun(runStart.run.run_id);
    expect(cancelled.state).toBe("cancelled");
    await expect(api.cancelRun(runStart.run.run_id)).rejects.toMatchObject({
      code: "invalid_state",
    });
    await expect(api.resumeRun(runStart.run.run_id)).rejects.toMatchObject({
      code: "invalid_state",
    });
  });

  it("keeps deterministic Stage 4 verification and session helper state", async () => {
    const api = new MockApi();
    const fallbackDisabledRun = await api.startRun({ site_id: fixtureSiteIds.xss });
    await expect(
      api.beginVerification(fallbackDisabledRun.run.run_id),
    ).rejects.toMatchObject({
      code: "invalid_state",
      message: "Browser fallback is disabled for this site",
    });

    const docRun = await api.startRun({ site_id: fixtureSiteDocs.site_id });
    const pending = {
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 2 as const,
      reason: "login" as const,
    };
    api.emitVerificationRequired(docRun.run.run_id, pending, 1);
    expect((await api.getRun(docRun.run.run_id)).pending_verification).toEqual(
      pending,
    );
    api.emitVerificationResolved(
      docRun.run.run_id,
      "failed",
      pending.host,
      2,
    );
    expect((await api.getRun(docRun.run.run_id)).pending_verification).toEqual(
      pending,
    );
    expect((await api.getRun(docRun.run.run_id)).state).toBe(
      "awaiting_verification",
    );
    api.emitVerificationResolved(docRun.run.run_id, "skipped", pending.host, 3);
    expect(
      (await api.getRun(docRun.run.run_id)).pending_verification,
    ).toBeNull();
    expect((await api.getRun(docRun.run.run_id)).state).toBe("running");
    expect(await api.pauseRun(docRun.run.run_id)).toMatchObject({
      state: "paused",
      pause_reason: "user",
    });
    expect(await api.resumeRun(docRun.run.run_id)).toMatchObject({
      state: "running",
      pause_reason: null,
    });

    const seededStatus = {
      cookie_header_present: true,
      cookie_header_length: 42,
      profile_exists: false,
    };
    api.seedSessionStatus(fixtureSiteDocs.site_id, seededStatus);
    expect(await api.getSessionStatus(fixtureSiteDocs.site_id)).toEqual(
      seededStatus,
    );
    expect(JSON.stringify(await api.getSessionStatus(fixtureSiteDocs.site_id))).not.toContain(
      "cookie_header_value",
    );
  });

  it("advances MockApi run event seq from replayFixtureEvents and syncs run snapshots", async () => {
    const api = new MockApi();
    const received: AppEvent[] = [];
    await api.subscribeEvents((event) => {
      received.push(event);
    });
    api.replayFixtureEvents();
    const replayed = await api.getRun(fixtureRunIds.primary);
    expect(replayed.state).toBe("completed");
    expect(replayed.pending_verification).toBeNull();
    expect(replayed.output_dir).toBe(fixtureRunSummary.output_dir);
    expect(replayed.progress).toEqual(fixtureRunProgress);
    expect(
      (await api.listRuns({ state: "completed" })).items.some(
        (run) => run.run_id === fixtureRunIds.primary,
      ),
    ).toBe(true);

    api.emitVerificationRequired(fixtureRunIds.primary, fixturePendingVerification);
    expect(received.at(-1)).toMatchObject({
      type: "verification_required",
      run_id: fixtureRunIds.primary,
      seq: 8,
    });
  });

  it("applies run state, progress, and finished events to MockApi snapshots", async () => {
    const api = new MockApi();
    api.emit({
      type: "run_state_changed",
      run_id: fixtureRunIds.primary,
      seq: 10,
      state: "paused",
      at: "2026-01-15T12:20:00.000Z",
      pause_reason: "user",
      error_summary: null,
    });
    expect(await api.getRun(fixtureRunIds.primary)).toMatchObject({
      state: "paused",
      pause_reason: "user",
    });
    api.emit({
      type: "run_progress",
      run_id: fixtureRunIds.primary,
      seq: 11,
      state: "paused",
      queued: 1,
      in_flight: 0,
      done: 8,
      failed: 1,
      skipped: 2,
      excluded: 3,
      pages_per_second: 1.5,
      active_hosts: 4,
      in_flight_requests: 3,
      downloaded_bytes: 2048,
      uploaded_bytes: 512,
    });
    expect((await api.getRun(fixtureRunIds.primary)).progress).toEqual({
      queued: 1,
      in_flight: 0,
      done: 8,
      failed: 1,
      skipped: 2,
      excluded: 3,
      pages_per_second: 1.5,
      active_hosts: 4,
      in_flight_requests: 3,
      downloaded_bytes: 2048,
      uploaded_bytes: 512,
    });
    const finishedProgress = {
      ...fixtureRunProgress,
      queued: 0,
      in_flight: 0,
      done: 12,
    };
    api.emit({
      type: "run_finished",
      run_id: fixtureRunIds.primary,
      seq: 12,
      state: "failed",
      output_dir: "C:\\Runs\\failed",
      progress: finishedProgress,
    });
    const finished = await api.getRun(fixtureRunIds.primary);
    expect(finished.state).toBe("failed");
    expect(finished.output_dir).toBe("C:\\Runs\\failed");
    expect(finished.pause_reason).toBeNull();
    expect(finished.pending_verification).toBeNull();
    expect(finished.finished_at).toBe(FIXTURE_UPDATED_AT);
    expect(finished.progress).toEqual(finishedProgress);
    expect(
      (await api.listRuns({ state: "failed" })).items.some(
        (run) => run.run_id === fixtureRunIds.primary,
      ),
    ).toBe(true);
  });

  it("emits verification_resolved from complete/skip and keeps snapshots consistent", async () => {
    const api = new MockApi();
    const received: AppEvent[] = [];
    await api.subscribeEvents((event) => {
      received.push(event);
    });
    api.emitVerificationRequired(
      fixtureRunIds.primary,
      fixturePendingVerification,
      20,
    );
    await api.beginVerification(fixtureRunIds.primary);
    await api.completeVerification(fixtureRunIds.primary);
    expect(received.at(-1)).toMatchObject({
      type: "verification_resolved",
      run_id: fixtureRunIds.primary,
      seq: 21,
      host: fixturePendingVerification.host,
      outcome: "resumed",
    });
    let run = await api.getRun(fixtureRunIds.primary);
    expect(run.pending_verification).toBeNull();
    expect(run.state).toBe("running");

    api.emitVerificationRequired(fixtureRunIds.primary);
    await api.beginVerification(fixtureRunIds.primary);
    await api.skipVerification(fixtureRunIds.primary);
    expect(received.at(-1)).toMatchObject({
      type: "verification_resolved",
      run_id: fixtureRunIds.primary,
      seq: 23,
      host: fixturePendingVerification.host,
      outcome: "skipped",
    });
    run = await api.getRun(fixtureRunIds.primary);
    expect(run.pending_verification).toBeNull();
    expect(run.state).toBe("running");
    expect(
      (await api.listRuns()).items.find(
        (candidate) => candidate.run_id === fixtureRunIds.primary,
      )?.pending_verification,
    ).toBeNull();
  });

  it("uses the run config snapshot and lifecycle state in beginVerification", async () => {
    const api = new MockApi();
    const disabledSite = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      name: "Snapshot off",
      root_url: "https://snapshot-off.test/",
      browser_fallback_enabled: false,
    });
    const disabledRun = await api.startRun({ site_id: disabledSite.site_id });
    await api.saveSite({
      ...fixtureSiteInput,
      site_id: disabledSite.site_id,
      name: "Snapshot off",
      root_url: "https://snapshot-off.test/",
      browser_fallback_enabled: true,
    });
    api.emitVerificationRequired(disabledRun.run.run_id);
    await expect(
      api.beginVerification(disabledRun.run.run_id),
    ).rejects.toMatchObject({
      code: "invalid_state",
      message: "Browser fallback is disabled for this site",
    });

    const docRun = await api.startRun({ site_id: fixtureSiteDocs.site_id });
    api.emitVerificationRequired(docRun.run.run_id);
    await api.saveSite({
      ...fixtureSiteInput,
      site_id: fixtureSiteDocs.site_id,
      name: fixtureSiteDocs.name,
      root_url: fixtureSiteDocs.root_url,
      url_exclude_patterns: fixtureSiteDocs.url_exclude_patterns,
      pattern_set_ids: fixtureSiteDocs.pattern_set_ids,
      browser_fallback_enabled: false,
    });
    await expect(api.beginVerification(docRun.run.run_id)).resolves.toBeNull();
    await api.pauseRun(docRun.run.run_id);
    await expect(api.beginVerification(docRun.run.run_id)).rejects.toMatchObject(
      {
        code: "invalid_state",
        message: expect.stringMatching(/paused/i),
      },
    );

    const queuedSite = await api.saveSite({
      ...fixtureSiteInput,
      site_id: null,
      name: "Queued site",
      root_url: "https://queued.test/",
    });
    const queuedRun = await api.startRun({ site_id: queuedSite.site_id });
    await expect(api.beginVerification(queuedRun.run.run_id)).rejects.toMatchObject(
      {
        code: "invalid_state",
        message: "Run is not awaiting verification",
      },
    );
  });
});
