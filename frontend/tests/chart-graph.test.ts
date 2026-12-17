import { describe, expect, it } from "vitest";
import {
  CHART_HOST_PALETTE,
  UNKNOWN_HOST,
  buildChartGraph,
  chartEdgeId,
  chartTopologyKey,
  filterGraphByHosts,
  getOutboundEntries,
  hostColorFor,
  searchChartGraph,
  shortenLabel,
} from "@/features/runs/chart-graph";
import {
  DEFAULT_FORCE_OPTIONS,
  computeLayoutBounds,
  createForceLayout,
  reheatLayout,
  resetLayoutPositions,
  seedPositionForUrl,
  settleForceLayout,
  stepForceLayout,
} from "@/features/runs/chart-layout";
import type { LinkRow } from "@/lib/ipc/types";

function row(overrides: Partial<LinkRow>): LinkRow {
  return {
    source_url: "https://docs.example.test/guide",
    target_url: "https://docs.example.test/reference",
    anchor_text: "Reference",
    kind: "link",
    source_host: "docs.example.test",
    target_host: "docs.example.test",
    source_depth: 1,
    exclusion_reason: null,
    ...overrides,
  };
}

const duplicateEdgeRow = row({
  anchor_text: "Reference redirect",
  kind: "redirect",
  source_depth: 2,
});
const blogRow = row({
  target_url: "https://blog.example.test/news",
  target_host: "blog.example.test",
  anchor_text: "Blog",
});
const externalRow = row({
  target_url: "https://external.example.test/docs",
  target_host: "external.example.test",
  anchor_text: "External docs",
});

describe("chart graph model", () => {
  it("derives nodes from link endpoints plus the root URL, groups by host, and dedupes directed edges", () => {
    const graph = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), duplicateEdgeRow, blogRow],
      external: [externalRow],
    });

    expect(graph.nodes).toHaveLength(5);
    expect(graph.edges).toHaveLength(3);
    expect(graph.linkRowCount).toBe(4);
    expect(graph.rootId).toBe("https://docs.example.test/");
    expect(graph.hosts).toEqual([
      "blog.example.test",
      "docs.example.test",
      "external.example.test",
    ]);
    expect(Object.keys(graph.hostColors)).toEqual(graph.hosts);
    for (const host of graph.hosts) {
      expect(graph.hostColors[host]).toBe(hostColorFor(host));
      expect(CHART_HOST_PALETTE).toContain(graph.hostColors[host]);
    }

    const root = graph.nodeById.get("https://docs.example.test/");
    expect(root?.isRoot).toBe(true);
    expect(root?.depth).toBe(0);
    expect(root?.host).toBe("docs.example.test");
    expect(root?.degree).toBe(0);

    const guide = graph.nodeById.get("https://docs.example.test/guide");
    expect(guide?.isRoot).toBe(false);
    expect(guide?.depth).toBe(1);
    expect(guide?.outbound).toBe(3);
    expect(guide?.inbound).toBe(0);
    expect(guide?.degree).toBe(3);
    expect(guide?.path).toBe("/guide");
    expect(guide?.label).toBe("/guide");

    const reference = graph.nodeById.get(
      "https://docs.example.test/reference",
    );
    expect(reference?.depth).toBeNull();
    expect(reference?.inbound).toBe(1);
    expect(reference?.outbound).toBe(0);
    expect(reference?.degree).toBe(1);

    const blog = graph.nodeById.get("https://blog.example.test/news");
    expect(blog?.host).toBe("blog.example.test");

    const deduped = graph.edgeById.get(
      chartEdgeId(
        "https://docs.example.test/guide",
        "https://docs.example.test/reference",
      ),
    );
    expect(deduped?.source).toBe("https://docs.example.test/guide");
    expect(deduped?.target).toBe("https://docs.example.test/reference");
    expect(deduped?.count).toBe(2);
    expect(deduped?.rows.map((link) => link.anchorText)).toEqual([
      "Reference",
      "Reference redirect",
    ]);
    expect(deduped?.kinds).toEqual(["link", "redirect"]);
    expect(deduped?.hasExternal).toBe(false);

    const externalEdge = graph.edgeById.get(
      chartEdgeId(
        "https://docs.example.test/guide",
        "https://external.example.test/docs",
      ),
    );
    expect(externalEdge?.hasExternal).toBe(true);
    expect(externalEdge?.rows[0]?.classification).toBe("external");

    const outbound = getOutboundEntries(graph, "https://docs.example.test/guide");
    expect(outbound).toHaveLength(4);
    expect(outbound.map((entry) => entry.row.anchorText)).toEqual([
      "Reference",
      "Reference redirect",
      "Blog",
      "External docs",
    ]);
    expect(outbound.map((entry) => entry.row.kind)).toEqual([
      "link",
      "redirect",
      "link",
      "link",
    ]);
  });

  it("handles missing root URLs, unparseable URLs, and fallback host fields safely", () => {
    const graph = buildChartGraph({
      rootUrl: null,
      internal: [
        row({
          source_url: "not a url",
          source_host: "Fallback.Example.Test.",
          target_url: "::::",
          target_host: "",
          anchor_text: "<b>hostile</b>",
        }),
      ],
    });
    expect(graph.rootId).toBeNull();
    expect(graph.nodes).toHaveLength(2);
    expect(graph.nodeById.get("not a url")?.host).toBe("fallback.example.test");
    expect(graph.nodeById.get("::::")?.host).toBe(UNKNOWN_HOST);
    expect(graph.nodeById.get("::::")?.path).toBe("::::");
    expect(graph.edges[0]?.rows[0]?.anchorText).toBe("<b>hostile</b>");
    expect(shortenLabel("a very long page path that should be truncated", 12)).toBe(
      "a very long…",
    );
    expect(shortenLabel("short", 12)).toBe("short");
  });

  it("keeps host colors stable when the host set changes", () => {
    const base = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow],
    });
    const docsColor = base.hostColors["docs.example.test"];
    expect(docsColor).toBe(hostColorFor("docs.example.test"));
    expect(hostColorFor("docs.example.test")).toBe(docsColor);

    const withEarlierHost = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [
        row({}),
        blogRow,
        row({
          target_url: "https://aaa.example.test/",
          target_host: "aaa.example.test",
        }),
      ],
    });
    expect(withEarlierHost.hostColors["docs.example.test"]).toBe(docsColor);
    expect(withEarlierHost.hostColors["blog.example.test"]).toBe(
      base.hostColors["blog.example.test"],
    );

    const withoutBlog = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({})],
    });
    expect(withoutBlog.hostColors["docs.example.test"]).toBe(docsColor);
  });

  it("computes a stable topology key for identical graphs regardless of row order", () => {
    const first = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow],
    });
    const sameTopology = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [
        blogRow,
        row({ anchor_text: "Changed anchor metadata" }),
        duplicateEdgeRow,
      ],
    });
    expect(chartTopologyKey(sameTopology)).toBe(chartTopologyKey(first));

    const addedNode = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow, externalRow],
    });
    expect(chartTopologyKey(addedNode)).not.toBe(chartTopologyKey(first));

    const addedEdge = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [
        row({}),
        blogRow,
        row({
          source_url: "https://blog.example.test/news",
          target_url: "https://docs.example.test/guide",
          source_host: "blog.example.test",
          target_host: "docs.example.test",
          anchor_text: "Back to guide",
          source_depth: 2,
        }),
      ],
    });
    expect(chartTopologyKey(addedEdge)).not.toBe(chartTopologyKey(first));

    const withoutRoot = buildChartGraph({
      rootUrl: null,
      internal: [row({}), blogRow],
    });
    expect(chartTopologyKey(withoutRoot)).not.toBe(chartTopologyKey(first));
  });

  it("filters nodes and edges by hidden hosts and recomputes visible degrees", () => {
    const graph = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow],
      external: [externalRow],
    });
    const same = filterGraphByHosts(graph, new Set());
    expect(same).toBe(graph);

    const withoutBlog = filterGraphByHosts(
      graph,
      new Set(["blog.example.test"]),
    );
    expect(withoutBlog.nodes.map((node) => node.id)).not.toContain(
      "https://blog.example.test/news",
    );
    expect(withoutBlog.edges).toHaveLength(2);
    expect(withoutBlog.linkRowCount).toBe(2);
    expect(withoutBlog.hosts).toEqual([
      "docs.example.test",
      "external.example.test",
    ]);
    expect(
      withoutBlog.nodeById.get("https://docs.example.test/guide")?.outbound,
    ).toBe(2);
    // Original graph is not mutated by filtered recomputation.
    expect(graph.nodeById.get("https://docs.example.test/guide")?.outbound).toBe(
      3,
    );

    const hiddenRoot = filterGraphByHosts(
      graph,
      new Set(["docs.example.test"]),
    );
    expect(hiddenRoot.rootId).toBeNull();
    expect(hiddenRoot.nodes.map((node) => node.host)).toEqual([
      "blog.example.test",
      "external.example.test",
    ]);
    expect(hiddenRoot.edges).toHaveLength(0);
    expect(hiddenRoot.linkRowCount).toBe(0);
  });

  it("searches pages by URL, host, anchor text, and kind while ignoring blank queries", () => {
    const graph = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow],
      external: [externalRow],
    });

    expect(searchChartGraph(graph, "   ")).toEqual({
      active: false,
      query: "",
      nodeIds: new Set(),
      edgeIds: new Set(),
      matchCount: 0,
    });

    const anchor = searchChartGraph(graph, "reference");
    expect(anchor.active).toBe(true);
    expect([...anchor.nodeIds].sort()).toEqual([
      "https://docs.example.test/guide",
      "https://docs.example.test/reference",
    ]);
    expect(anchor.matchCount).toBe(2);
    expect(anchor.edgeIds.size).toBe(1);

    const host = searchChartGraph(graph, "blog.example.test");
    expect(host.nodeIds.has("https://blog.example.test/news")).toBe(true);
    expect(host.nodeIds.has("https://docs.example.test/guide")).toBe(true);

    const externalAnchor = searchChartGraph(graph, "external docs");
    expect(externalAnchor.nodeIds.has("https://external.example.test/docs")).toBe(
      true,
    );
    expect(externalAnchor.edgeIds.size).toBe(1);

    const kind = searchChartGraph(graph, "redirect");
    expect(kind.active).toBe(true);
    expect(kind.matchCount).toBe(0);

    const miss = searchChartGraph(graph, "missing-page");
    expect(miss.active).toBe(true);
    expect(miss.matchCount).toBe(0);
  });
});

describe("chart force layout", () => {
  it("seeds positions deterministically from URL hashes and keeps the root centered", () => {
    const first = seedPositionForUrl("https://docs.example.test/guide");
    const second = seedPositionForUrl("https://docs.example.test/guide");
    expect(first).toEqual(second);
    expect(Number.isFinite(first.x)).toBe(true);
    expect(Number.isFinite(first.y)).toBe(true);
    expect(seedPositionForUrl("https://docs.example.test/reference")).not.toEqual(
      first,
    );

    const graph = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow],
    });
    const layoutA = createForceLayout(graph.nodes, graph.edges, null, graph.rootId);
    const layoutB = createForceLayout(graph.nodes, graph.edges, null, graph.rootId);
    const root = layoutA.nodeById.get("https://docs.example.test/");
    expect(root?.x).toBe(0);
    expect(root?.y).toBe(0);
    expect(
      layoutA.nodes.map((node) => [node.id, node.x, node.y]),
    ).toEqual(layoutB.nodes.map((node) => [node.id, node.x, node.y]));
  });

  it("preserves existing node positions on reconcile, supports reheat, and resets deterministically", () => {
    const graph = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow],
    });
    const layout = createForceLayout(graph.nodes, graph.edges, null, graph.rootId);
    const guide = layout.nodeById.get("https://docs.example.test/guide");
    if (!guide) {
      throw new Error("guide node missing");
    }
    guide.x = 123;
    guide.y = -45;
    guide.vx = 2;
    settleForceLayout(layout, null, 4);
    expect(layout.alpha).toBeLessThanOrEqual(DEFAULT_FORCE_OPTIONS.alphaMin);

    const recreated = createForceLayout(
      graph.nodes,
      graph.edges,
      layout,
      graph.rootId,
    );
    const preserved = recreated.nodeById.get("https://docs.example.test/guide");
    expect(preserved?.x).toBe(guide.x);
    expect(preserved?.y).toBe(guide.y);
    expect(recreated.alpha).toBeGreaterThan(DEFAULT_FORCE_OPTIONS.alphaMin);

    recreated.ticks = DEFAULT_FORCE_OPTIONS.maxTicks;
    recreated.alpha = 0.5;
    expect(stepForceLayout(recreated, null)).toBe(false);
    reheatLayout(recreated, 0.8);
    expect(recreated.alpha).toBeGreaterThanOrEqual(0.8);
    expect(recreated.ticks).toBe(0);
    expect(stepForceLayout(recreated, null)).toBe(true);
    expect(recreated.ticks).toBe(1);

    resetLayoutPositions(recreated);
    const reset = recreated.nodeById.get("https://docs.example.test/guide");
    const seeded = seedPositionForUrl("https://docs.example.test/guide");
    expect(reset?.x).toBe(seeded.x);
    expect(reset?.y).toBe(seeded.y);
    expect(recreated.alpha).toBe(1);
    expect(recreated.ticks).toBe(0);
  });

  it("steps springs, repulsion, centering, active-host filtering, and pinned drags without NaNs", () => {
    const graph = buildChartGraph({
      rootUrl: "https://docs.example.test/",
      internal: [row({}), blogRow],
    });
    const layout = createForceLayout(graph.nodes, graph.edges, null, graph.rootId);
    const initialBounds = computeLayoutBounds(layout);
    expect(initialBounds).not.toBeNull();

    const stillMoving = stepForceLayout(layout, null);
    expect(stillMoving).toBe(true);
    expect(layout.ticks).toBe(1);
    expect(layout.alpha).toBeLessThan(1);
    for (const node of layout.nodes) {
      expect(Number.isFinite(node.x)).toBe(true);
      expect(Number.isFinite(node.y)).toBe(true);
    }

    // Hidden hosts are excluded from simulation and keep their positions.
    const hiddenId = "https://blog.example.test/news";
    const hiddenBefore = layout.nodeById.get(hiddenId);
    const visibleIds = new Set(
      graph.nodes.map((node) => node.id).filter((id) => id !== hiddenId),
    );
    for (let index = 0; index < 5; index += 1) {
      stepForceLayout(layout, visibleIds);
    }
    const hiddenAfter = layout.nodeById.get(hiddenId);
    expect(hiddenAfter?.x).toBe(hiddenBefore?.x);
    expect(hiddenAfter?.y).toBe(hiddenBefore?.y);

    // A pinned (dragged) node stays under the pointer while neighbors move.
    const pinnedId = "https://docs.example.test/guide";
    const pinned = layout.nodeById.get(pinnedId);
    if (!pinned) {
      throw new Error("pinned node missing");
    }
    pinned.x = 200;
    pinned.y = 100;
    stepForceLayout(layout, null, DEFAULT_FORCE_OPTIONS, new Set([pinnedId]));
    expect(pinned.x).toBe(200);
    expect(pinned.y).toBe(100);

    // Deterministic simulation across runs.
    const graphA = createForceLayout(graph.nodes, graph.edges, null, graph.rootId);
    const graphB = createForceLayout(graph.nodes, graph.edges, null, graph.rootId);
    for (let index = 0; index < 12; index += 1) {
      stepForceLayout(graphA);
      stepForceLayout(graphB);
    }
    expect(graphA.nodes.map((node) => [node.x, node.y])).toEqual(
      graphB.nodes.map((node) => [node.x, node.y]),
    );

    settleForceLayout(graphA, null, 60);
    expect(graphA.alpha).toBeLessThanOrEqual(DEFAULT_FORCE_OPTIONS.alphaMin);
    expect(stepForceLayout(graphA, null)).toBe(false);
  });

  it("handles 1,200 nodes and 1,800 edges within a bounded time", () => {
    const nodes = Array.from({ length: 1200 }, (_, index) => ({
      id: `https://large.example.test/page-${index}`,
    }));
    const edges = Array.from({ length: 1800 }, (_, index) => ({
      source: nodes[index % 1200].id,
      target: nodes[(index * 7 + 13) % 1200].id,
    }));
    const layout = createForceLayout(nodes, edges, null, nodes[0].id);
    const started = performance.now();
    settleForceLayout(layout, null, 30);
    const elapsed = performance.now() - started;
    expect(elapsed).toBeLessThan(5000);
    expect(layout.nodes).toHaveLength(1200);
    expect(layout.edges).toHaveLength(1800);
    for (const node of layout.nodes) {
      expect(Number.isFinite(node.x)).toBe(true);
      expect(Number.isFinite(node.y)).toBe(true);
    }
    const bounds = computeLayoutBounds(layout);
    expect(bounds).not.toBeNull();
    expect(bounds!.maxX - bounds!.minX).toBeGreaterThan(0);
  });
});
