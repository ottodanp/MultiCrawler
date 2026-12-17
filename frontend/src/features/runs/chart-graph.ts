import type { LinkClassification, LinkRow } from "@/lib/ipc/types";

/**
 * Pure graph-model helpers for the Run Details Chart tab. Everything here is
 * deterministic and independent of React/canvas so it can be unit tested.
 */

export const CHART_HOST_PALETTE = [
  "#38bdf8",
  "#a78bfa",
  "#34d399",
  "#fbbf24",
  "#fb7185",
  "#60a5fa",
  "#f97316",
  "#2dd4bf",
  "#c084fc",
  "#4ade80",
  "#f472b6",
  "#facc15",
] as const;

export const UNKNOWN_HOST = "(unknown host)";

export interface ChartLink {
  sourceUrl: string;
  targetUrl: string;
  anchorText: string;
  kind: LinkRow["kind"];
  classification: LinkClassification;
  sourceDepth: number;
  exclusionReason: LinkRow["exclusion_reason"];
}

export interface ChartNode {
  id: string;
  url: string;
  host: string;
  path: string;
  label: string;
  isRoot: boolean;
  depth: number | null;
  inbound: number;
  outbound: number;
  degree: number;
}

export interface ChartEdge {
  id: string;
  source: string;
  target: string;
  rows: ChartLink[];
  count: number;
  kinds: LinkRow["kind"][];
  hasExternal: boolean;
}

export interface ChartGraph {
  nodes: ChartNode[];
  edges: ChartEdge[];
  nodeById: Map<string, ChartNode>;
  edgeById: Map<string, ChartEdge>;
  hosts: string[];
  hostColors: Record<string, string>;
  rootId: string | null;
  linkRowCount: number;
}

export interface ChartGraphInput {
  rootUrl?: string | null;
  rootHost?: string | null;
  internal?: readonly LinkRow[];
  external?: readonly LinkRow[];
}

export interface ChartSearchResult {
  active: boolean;
  query: string;
  nodeIds: Set<string>;
  edgeIds: Set<string>;
  matchCount: number;
}

export function chartEdgeId(source: string, target: string): string {
  return `${source}\u0000${target}`;
}

export function normalizeHost(host: string | null | undefined): string {
  if (typeof host !== "string") {
    return "";
  }
  return host.trim().toLowerCase().replace(/\.$/, "");
}

function hostFromUrl(url: string): string {
  if (typeof url !== "string") {
    return "";
  }
  try {
    const parsed = new URL(url);
    return normalizeHost(parsed.hostname);
  } catch {
    return "";
  }
}

function pathFromUrl(url: string): string {
  if (typeof url !== "string") {
    return "";
  }
  try {
    const parsed = new URL(url);
    const path = `${parsed.pathname || "/"}${parsed.search || ""}`;
    return path || "/";
  } catch {
    return url;
  }
}

export function shortenLabel(label: string, maxChars = 28): string {
  if (maxChars <= 1 || label.length <= maxChars) {
    return label;
  }
  return `${label.slice(0, maxChars - 1)}…`;
}

function hashHost(host: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < host.length; index += 1) {
    hash ^= host.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

/** Host color depends only on the host string, never on the host set. */
export function hostColorFor(host: string): string {
  return CHART_HOST_PALETTE[hashHost(host) % CHART_HOST_PALETTE.length];
}

export function assignHostColors(hosts: readonly string[]): Record<string, string> {
  const colors: Record<string, string> = {};
  for (const host of hosts) {
    colors[host] = hostColorFor(host);
  }
  return colors;
}

/**
 * Stable identity of a graph's topology (sorted node IDs + sorted directed
 * edge IDs). Metadata-only refetches keep the same key so layout/simulation
 * does not reheat or move nodes.
 */
export function chartTopologyKey(graph: ChartGraph): string {
  const nodeIds = graph.nodes.map((node) => node.id).sort();
  const edgeIds = graph.edges.map((edge) => edge.id).sort();
  return JSON.stringify([nodeIds, edgeIds]);
}

export function chartHostColor(graph: ChartGraph, host: string): string {
  return graph.hostColors[host] ?? "#94a3b8";
}

export function buildChartGraph(input: ChartGraphInput): ChartGraph {
  const internalRows = input.internal ?? [];
  const externalRows = input.external ?? [];
  const allRows: Array<{ row: LinkRow; classification: LinkClassification }> = [
    ...internalRows.map((row) => ({ row, classification: "internal" as const })),
    ...externalRows.map((row) => ({ row, classification: "external" as const })),
  ];

  // Host fallback from the row DTO in case a URL string cannot be parsed.
  const hostFallback = new Map<string, string>();
  for (const { row } of allRows) {
    const sourceHost = normalizeHost(row.source_host);
    const targetHost = normalizeHost(row.target_host);
    if (sourceHost && !hostFallback.has(row.source_url)) {
      hostFallback.set(row.source_url, sourceHost);
    }
    if (targetHost && !hostFallback.has(row.target_url)) {
      hostFallback.set(row.target_url, targetHost);
    }
  }

  const hostFor = (url: string): string =>
    hostFromUrl(url) || hostFallback.get(url) || UNKNOWN_HOST;

  const nodeById = new Map<string, ChartNode>();
  const nodes: ChartNode[] = [];

  function ensureNode(url: string): ChartNode {
    const existing = nodeById.get(url);
    if (existing) {
      return existing;
    }
    const path = pathFromUrl(url);
    const node: ChartNode = {
      id: url,
      url,
      host: hostFor(url),
      path,
      label: path,
      isRoot: false,
      depth: null,
      inbound: 0,
      outbound: 0,
      degree: 0,
    };
    nodeById.set(url, node);
    nodes.push(node);
    return node;
  }

  const trimmedRootUrl =
    typeof input.rootUrl === "string" ? input.rootUrl.trim() : "";
  let rootId: string | null = null;
  if (trimmedRootUrl) {
    const root = ensureNode(trimmedRootUrl);
    root.isRoot = true;
    root.depth = 0;
    const fallbackRootHost = normalizeHost(input.rootHost);
    if (root.host === UNKNOWN_HOST && fallbackRootHost) {
      root.host = fallbackRootHost;
    }
    rootId = root.id;
  }

  const edgeById = new Map<string, ChartEdge>();
  const edges: ChartEdge[] = [];

  for (const { row, classification } of allRows) {
    const sourceNode = ensureNode(row.source_url);
    const targetNode = ensureNode(row.target_url);
    const link: ChartLink = {
      sourceUrl: row.source_url,
      targetUrl: row.target_url,
      anchorText: typeof row.anchor_text === "string" ? row.anchor_text : "",
      kind: row.kind,
      classification,
      sourceDepth: row.source_depth,
      exclusionReason: row.exclusion_reason ?? null,
    };

    const depth = row.source_depth;
    if (!sourceNode.isRoot && Number.isFinite(depth)) {
      sourceNode.depth =
        sourceNode.depth === null ? depth : Math.min(sourceNode.depth, depth);
    }

    const id = chartEdgeId(sourceNode.id, targetNode.id);
    let edge = edgeById.get(id);
    if (!edge) {
      edge = {
        id,
        source: sourceNode.id,
        target: targetNode.id,
        rows: [],
        count: 0,
        kinds: [],
        hasExternal: false,
      };
      edgeById.set(id, edge);
      edges.push(edge);
    }
    edge.rows.push(link);
    edge.count = edge.rows.length;
    if (!edge.kinds.includes(link.kind)) {
      edge.kinds.push(link.kind);
    }
    if (classification === "external") {
      edge.hasExternal = true;
    }
  }

  for (const edge of edges) {
    const sourceNode = nodeById.get(edge.source);
    const targetNode = nodeById.get(edge.target);
    if (sourceNode) {
      sourceNode.outbound += 1;
    }
    if (targetNode) {
      targetNode.inbound += 1;
    }
  }
  for (const node of nodes) {
    node.degree = node.inbound + node.outbound;
  }

  const hosts = [...new Set(nodes.map((node) => node.host))].sort();
  const hostColors = assignHostColors(hosts);
  const linkRowCount = edges.reduce((sum, edge) => sum + edge.count, 0);

  return {
    nodes,
    edges,
    nodeById,
    edgeById,
    hosts,
    hostColors,
    rootId,
    linkRowCount,
  };
}

export function filterGraphByHosts(
  graph: ChartGraph,
  hiddenHosts: ReadonlySet<string>,
): ChartGraph {
  if (hiddenHosts.size === 0) {
    return graph;
  }
  const nodes = graph.nodes
    .filter((node) => !hiddenHosts.has(node.host))
    .map((node) => ({ ...node, inbound: 0, outbound: 0, degree: 0 }));
  const nodeById = new Map(nodes.map((node) => [node.id, node]));
  const edges = graph.edges.filter(
    (edge) => nodeById.has(edge.source) && nodeById.has(edge.target),
  );
  for (const edge of edges) {
    const sourceNode = nodeById.get(edge.source);
    const targetNode = nodeById.get(edge.target);
    if (sourceNode) {
      sourceNode.outbound += 1;
    }
    if (targetNode) {
      targetNode.inbound += 1;
    }
  }
  for (const node of nodes) {
    node.degree = node.inbound + node.outbound;
  }
  const edgeById = new Map(edges.map((edge) => [edge.id, edge]));
  const hosts = [...new Set(nodes.map((node) => node.host))].sort();
  const rootId =
    graph.rootId !== null && nodeById.has(graph.rootId) ? graph.rootId : null;
  const linkRowCount = edges.reduce((sum, edge) => sum + edge.count, 0);
  return {
    ...graph,
    nodes,
    edges,
    nodeById,
    edgeById,
    hosts,
    rootId,
    linkRowCount,
  };
}

export function searchChartGraph(
  graph: ChartGraph,
  query: string,
): ChartSearchResult {
  const needle = typeof query === "string" ? query.trim().toLowerCase() : "";
  if (!needle) {
    return {
      active: false,
      query: "",
      nodeIds: new Set(),
      edgeIds: new Set(),
      matchCount: 0,
    };
  }
  const nodeIds = new Set<string>();
  const edgeIds = new Set<string>();

  const matchesText = (value: string): boolean =>
    typeof value === "string" && value.toLowerCase().includes(needle);

  for (const edge of graph.edges) {
    let edgeMatches =
      matchesText(edge.source) || matchesText(edge.target);
    const sourceNode = graph.nodeById.get(edge.source);
    const targetNode = graph.nodeById.get(edge.target);
    if (
      sourceNode &&
      (matchesText(sourceNode.path) || matchesText(sourceNode.host))
    ) {
      edgeMatches = true;
    }
    if (
      targetNode &&
      (matchesText(targetNode.path) || matchesText(targetNode.host))
    ) {
      edgeMatches = true;
    }
    for (const row of edge.rows) {
      if (
        matchesText(row.anchorText) ||
        matchesText(row.kind) ||
        matchesText(row.sourceUrl) ||
        matchesText(row.targetUrl)
      ) {
        edgeMatches = true;
        break;
      }
    }
    if (edgeMatches) {
      edgeIds.add(edge.id);
      nodeIds.add(edge.source);
      nodeIds.add(edge.target);
    }
  }

  for (const node of graph.nodes) {
    if (
      matchesText(node.url) ||
      matchesText(node.host) ||
      matchesText(node.path) ||
      matchesText(node.label) ||
      nodeIds.has(node.id)
    ) {
      nodeIds.add(node.id);
    }
  }

  return {
    active: true,
    query: needle,
    nodeIds,
    edgeIds,
    matchCount: nodeIds.size,
  };
}

export function getOutboundEntries(
  graph: ChartGraph,
  nodeId: string,
): Array<{ edge: ChartEdge; row: ChartLink }> {
  const entries: Array<{ edge: ChartEdge; row: ChartLink }> = [];
  for (const edge of graph.edges) {
    if (edge.source !== nodeId) {
      continue;
    }
    for (const row of edge.rows) {
      entries.push({ edge, row });
    }
  }
  return entries;
}
