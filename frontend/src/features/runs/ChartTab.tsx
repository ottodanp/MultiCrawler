"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Input,
  Row,
  Tag,
  Text,
  ToggleButton,
} from "@once-ui-system/core";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { NoChartLinksEmptyState } from "@/features/runs/EmptyStates";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { MultiCrawlerApi } from "@/lib/ipc/api";
import type {
  LinkClassification,
  LinkQuery,
  LinkRow,
  SubdomainList,
} from "@/lib/ipc/types";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { isTerminalRunState } from "@/lib/store/event-reducer";
import { ChartRunChooser } from "./ChartRunChooser";
import { GraphCanvas, type ChartFocusRequest } from "./GraphCanvas";
import {
  buildChartGraph,
  chartHostColor,
  filterGraphByHosts,
  getOutboundEntries,
  normalizeHost,
  searchChartGraph,
} from "./chart-graph";

// Strictly shorter than the contract's 250 ms event coalescing window so a
// sustained run_data_changed stream cannot starve refetches.
const REFETCH_DEBOUNCE_MS = 120;
// Backend clamps list_run_links page size to 1000 rows.
export const CHART_LINK_PAGE_LIMIT = 1000;

type ChartSelection =
  | { kind: "node"; id: string }
  | { kind: "edge"; id: string }
  | null;

interface PagedLinksState {
  rows: LinkRow[] | null;
  loading: boolean;
  error: string | null;
}

function usePagedRunLinks(
  api: MultiCrawlerApi,
  runId: string,
  classification: LinkClassification,
  enabled: boolean,
  refetchToken: number,
) {
  const [state, setState] = useState<PagedLinksState>(() => ({
    rows: null,
    loading: enabled,
    error: null,
  }));
  const [reloadToken, setReloadToken] = useState(0);
  const requestIdRef = useRef(0);

  const retry = useCallback(() => {
    // Retry keeps already-loaded rows/chart mounted; only an initial error
    // (rows === null) shows the blocking loading placeholder again.
    setState((current) => ({
      rows: current.rows,
      loading: enabled,
      error: null,
    }));
    setReloadToken((current) => current + 1);
  }, [enabled]);

  useEffect(() => {
    const requestId = ++requestIdRef.current;
    if (!enabled) {
      setState((current) =>
        current.rows === null && !current.loading && current.error === null
          ? current
          : { rows: null, loading: false, error: null },
      );
      return;
    }
    let cancelled = false;
    setState((current) => ({
      rows: current.rows,
      loading: true,
      error: null,
    }));
    void (async () => {
      try {
        const rows: LinkRow[] = [];
        const seenCursors = new Set<string>();
        let cursor: string | undefined;
        for (;;) {
          const query: LinkQuery = {
            classification,
            limit: CHART_LINK_PAGE_LIMIT,
          };
          if (cursor !== undefined) {
            query.cursor = cursor;
          }
          const page = await api.listRunLinks(runId, query);
          if (cancelled || requestId !== requestIdRef.current) {
            return;
          }
          rows.push(...page.items);
          if (page.next_cursor === null) {
            break;
          }
          if (page.next_cursor === cursor || seenCursors.has(page.next_cursor)) {
            throw new Error(
              "Link pagination returned a repeated cursor; chart loading stopped.",
            );
          }
          seenCursors.add(page.next_cursor);
          cursor = page.next_cursor;
        }
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setState({ rows, loading: false, error: null });
      } catch (caught: unknown) {
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setState((current) => ({
          rows: current.rows,
          loading: false,
          error: describeError(caught),
        }));
      }
    })();
    return () => {
      cancelled = true;
      requestIdRef.current += 1;
    };
  }, [api, classification, enabled, refetchToken, reloadToken, runId]);

  return { ...state, retry };
}

function hostnameOf(url: string | null): string | null {
  if (!url) {
    return null;
  }
  try {
    const parsed = new URL(url);
    return parsed.hostname ? parsed.hostname.toLowerCase() : null;
  } catch {
    return null;
  }
}

const tableStyle: CSSProperties = {
  width: "100%",
  minWidth: "52rem",
  borderCollapse: "collapse",
};

const thStyle: CSSProperties = {
  textAlign: "left",
  padding: "var(--static-space-8)",
  borderBottom: "1px solid var(--neutral-border-alpha-medium)",
  whiteSpace: "nowrap",
  position: "sticky",
  top: 0,
  background: "var(--surface-background)",
  zIndex: 1,
};

const tdStyle: CSSProperties = {
  padding: "var(--static-space-8)",
  borderTop: "1px solid var(--neutral-border-alpha-medium)",
  verticalAlign: "top",
};

const urlStyle: CSSProperties = {
  overflowWrap: "anywhere",
  wordBreak: "break-word",
};

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

export interface ChartTabProps {
  runId: string;
  navigate?: (route: Route) => void;
  fullscreen?: boolean;
  showRunChooser?: boolean;
}

export function ChartTab({
  runId,
  navigate,
  fullscreen = false,
  showRunChooser = true,
}: ChartTabProps) {
  const api = useMultiCrawlerApi();
  const { state } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const [includeExternal, setIncludeExternal] = useState(false);
  const [refetchToken, setRefetchToken] = useState(0);
  const [subdomains, setSubdomains] = useState<SubdomainList | null>(null);
  const [hiddenHosts, setHiddenHosts] = useState<Set<string>>(
    () => new Set<string>(),
  );
  const [searchInput, setSearchInput] = useState("");
  const [selection, setSelection] = useState<ChartSelection>(null);
  const [focusRequest, setFocusRequest] = useState<ChartFocusRequest | null>(
    null,
  );
  const focusNonceRef = useRef(0);

  const internalLinks = usePagedRunLinks(
    api,
    runId,
    "internal",
    true,
    refetchToken,
  );
  const externalLinks = usePagedRunLinks(
    api,
    runId,
    "external",
    includeExternal,
    refetchToken,
  );

  const run = state.runs.find((candidate) => candidate.run_id === runId) ?? null;
  const config = state.runConfigs[runId] ?? null;
  const rootUrl = config?.root_url ?? run?.root_url ?? null;
  const isTerminal = run !== null && isTerminalRunState(run.state);
  const linksSeq = state.runDataSeq[runId]?.links ?? 0;
  const lastHandledSeqRef = useRef(linksSeq);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const list = await api.listRunSubdomains(runId);
        if (!cancelled) {
          setSubdomains(list);
        }
      } catch {
        // Subdomain metadata only enriches root-host labeling; host grouping
        // falls back to URL hosts and row host fields when it is unavailable.
        if (!cancelled) {
          setSubdomains(null);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [api, runId]);

  useEffect(() => {
    if (linksSeq <= lastHandledSeqRef.current) {
      return;
    }
    const targetSeq = linksSeq;
    const timer = setTimeout(() => {
      lastHandledSeqRef.current = targetSeq;
      setRefetchToken((current) => current + 1);
    }, REFETCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [linksSeq]);

  const rootHost = useMemo(() => {
    const fromUrl = hostnameOf(rootUrl);
    if (fromUrl) {
      return normalizeHost(fromUrl);
    }
    const fromSubdomains =
      subdomains?.active.find((record) => record.is_root)?.host ?? null;
    return fromSubdomains ? normalizeHost(fromSubdomains) : null;
  }, [rootUrl, subdomains]);

  const graph = useMemo(
    () =>
      buildChartGraph({
        rootUrl,
        rootHost,
        internal: internalLinks.rows ?? [],
        external: includeExternal ? (externalLinks.rows ?? []) : [],
      }),
    [
      externalLinks.rows,
      includeExternal,
      internalLinks.rows,
      rootHost,
      rootUrl,
    ],
  );

  const visibleGraph = useMemo(
    () => filterGraphByHosts(graph, hiddenHosts),
    [graph, hiddenHosts],
  );

  const searchResult = useMemo(
    () => searchChartGraph(visibleGraph, searchInput),
    [searchInput, visibleGraph],
  );
  const matchedNodeIds = searchResult.active ? searchResult.nodeIds : null;
  const matchedEdgeIds = searchResult.active ? searchResult.edgeIds : null;

  const selectedNode =
    selection?.kind === "node"
      ? (visibleGraph.nodeById.get(selection.id) ?? null)
      : null;
  const selectedEdge =
    selection?.kind === "edge"
      ? (visibleGraph.edgeById.get(selection.id) ?? null)
      : null;

  const outboundEntries = useMemo(
    () =>
      selectedNode ? getOutboundEntries(visibleGraph, selectedNode.id) : [],
    [selectedNode, visibleGraph],
  );

  const listNodes = useMemo(
    () =>
      searchResult.active
        ? visibleGraph.nodes.filter((node) => searchResult.nodeIds.has(node.id))
        : visibleGraph.nodes,
    [searchResult, visibleGraph.nodes],
  );
  const listEdges = useMemo(
    () =>
      searchResult.active
        ? visibleGraph.edges.filter((edge) => searchResult.edgeIds.has(edge.id))
        : visibleGraph.edges,
    [searchResult, visibleGraph.edges],
  );
  const firstMatchedNode = listNodes[0] ?? null;

  function toggleHost(host: string) {
    const nextHidden = new Set(hiddenHosts);
    if (nextHidden.has(host)) {
      nextHidden.delete(host);
    } else {
      nextHidden.add(host);
    }
    setHiddenHosts(nextHidden);
    const nextVisible = filterGraphByHosts(graph, nextHidden);
    setSelection((current) => {
      if (!current) {
        return current;
      }
      if (current.kind === "node" && nextVisible.nodeById.has(current.id)) {
        return current;
      }
      if (current.kind === "edge" && nextVisible.edgeById.has(current.id)) {
        return current;
      }
      return null;
    });
  }

  function focusNodeOnChart(nodeId: string) {
    focusNonceRef.current += 1;
    setFocusRequest({ nodeId, nonce: focusNonceRef.current });
  }

  function selectAndFocusNode(nodeId: string) {
    setSelection({ kind: "node", id: nodeId });
    focusNodeOnChart(nodeId);
  }

  function handleSearchKeyDown(
    event: ReactKeyboardEvent<HTMLInputElement>,
  ) {
    if (event.key === "Enter" && firstMatchedNode) {
      event.preventDefault();
      selectAndFocusNode(firstMatchedNode.id);
    } else if (event.key === "Escape" && searchInput) {
      event.preventDefault();
      setSearchInput("");
    }
  }

  const internalReady = internalLinks.rows !== null;
  const initialLoading =
    !internalReady && internalLinks.loading && internalLinks.error === null;
  const internalBlockingError =
    !internalReady && internalLinks.error !== null ? internalLinks.error : null;
  const externalLoading = includeExternal && externalLinks.loading;
  const externalBlocked =
    includeExternal &&
    externalLinks.rows === null &&
    externalLinks.error !== null;
  const showEmpty =
    internalReady &&
    graph.edges.length === 0 &&
    !externalLoading &&
    !externalBlocked;
  const showChart = internalReady && !showEmpty && graph.edges.length > 0;
  const externalError = includeExternal ? externalLinks.error : null;
  const internalRefreshError = internalReady ? internalLinks.error : null;

  const hostCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const node of graph.nodes) {
      counts.set(node.host, (counts.get(node.host) ?? 0) + 1);
    }
    return counts;
  }, [graph.nodes]);

  const nodeTag = `${visibleGraph.nodes.length} page${
    visibleGraph.nodes.length === 1 ? "" : "s"
  }`;
  const edgeTag = `${visibleGraph.edges.length} edge${
    visibleGraph.edges.length === 1 ? "" : "s"
  }`;
  const rowTag = `${visibleGraph.linkRowCount} link row${
    visibleGraph.linkRowCount === 1 ? "" : "s"
  }`;
  const hostTag = `${visibleGraph.hosts.length} host${
    visibleGraph.hosts.length === 1 ? "" : "s"
  }`;

  return (
    <Column
      className={
        fullscreen ? "mc-chart-tab mc-chart-tab-fullscreen" : "mc-chart-tab"
      }
      fillWidth
      gap="16"
    >
      <Row
        fillWidth
        gap="12"
        horizontal="between"
        vertical="start"
        wrap
      >
        <Column gap="4" flex={1} minWidth="16rem">
          <Heading as="h3" textVariant="display-strong-xs">
            Link chart
          </Heading>
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Crawled pages as nodes and recorded links as directed edges,
            grouped and colored by host. The root page is ringed. Internal
            links only by default.
          </Text>
        </Column>
        <Row gap="8" vertical="end" wrap>
          {showRunChooser ? (
            <ChartRunChooser
              runId={runId}
              fullscreen={fullscreen}
              navigate={go}
            />
          ) : null}
          <ToggleButton
            id="mc-chart-include-external"
            label="Include external links"
            selected={includeExternal}
            onClick={() => setIncludeExternal((current) => !current)}
          />
          {!fullscreen ? (
            <Button
              id="mc-chart-fullscreen-open"
              type="button"
              variant="secondary"
              size="s"
              label="Full screen"
              aria-label="Full screen"
              onClick={() => go({ view: "chart-fullscreen", runId })}
            />
          ) : null}
        </Row>
      </Row>

      {initialLoading ? (
        <Text role="status" textVariant="body-default-s" onBackground="neutral-weak">
          Loading chart…
        </Text>
      ) : null}

      {internalBlockingError ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load chart links"
            description={internalBlockingError}
          />
          <Row>
            <Button
              variant="secondary"
              label="Retry"
              onClick={internalLinks.retry}
            />
          </Row>
        </Column>
      ) : null}

      {internalRefreshError ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not refresh chart links"
            description={internalRefreshError}
          />
          <Row>
            <Button
              variant="secondary"
              label="Retry"
              onClick={internalLinks.retry}
            />
          </Row>
        </Column>
      ) : null}

      {externalError ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load external links"
            description={externalError}
          />
          <Row>
            <Button
              variant="secondary"
              label="Retry external links"
              onClick={externalLinks.retry}
            />
          </Row>
        </Column>
      ) : null}

      {internalReady && internalLinks.loading ? (
        <Text role="status" textVariant="body-default-s" onBackground="neutral-weak">
          Refreshing chart links…
        </Text>
      ) : null}

      {includeExternal &&
      externalLoading &&
      externalLinks.rows === null &&
      !externalError ? (
        <Text role="status" textVariant="body-default-s" onBackground="neutral-weak">
          Loading external links…
        </Text>
      ) : null}

      {showEmpty ? <NoChartLinksEmptyState isTerminal={isTerminal} /> : null}

      {showChart ? (
        <>
          <Column fillWidth gap="8">
            <Input
              id="chart-search"
              label="Search pages and links"
              placeholder="Find a page by URL, host, or anchor text"
              value={searchInput}
              onChange={(event) => setSearchInput(event.target.value)}
              onKeyDown={handleSearchKeyDown}
              fillWidth
            />
            {searchResult.active ? (
              <Text
                textVariant="body-default-s"
                onBackground="neutral-weak"
                style={{ overflowWrap: "anywhere" }}
              >
                {searchResult.matchCount === 0
                  ? `No pages match "${searchInput.trim()}".`
                  : `${searchResult.matchCount} page${
                      searchResult.matchCount === 1 ? "" : "s"
                    } match "${searchInput.trim()}". Press Enter to focus the first match.`}
              </Text>
            ) : null}
            <Row gap="8" wrap vertical="center" aria-label="Chart summary">
              <Tag size="s" label={nodeTag} />
              <Tag size="s" label={edgeTag} />
              <Tag size="s" label={rowTag} />
              <Tag size="s" label={hostTag} />
            </Row>
          </Column>

          <Column fillWidth gap="8">
            <Row
              gap="8"
              wrap
              vertical="center"
              role="group"
              aria-label="Host filters"
            >
              <Text textVariant="label-default-s" onBackground="neutral-weak">
                Hosts
              </Text>
              {graph.hosts.map((host) => {
                const visible = !hiddenHosts.has(host);
                const count = hostCounts.get(host) ?? 0;
                return (
                  <ToggleButton
                    key={host}
                    size="s"
                    selected={visible}
                    onClick={() => toggleHost(host)}
                  >
                    <span className="mc-chart-legend-item">
                      <span
                        className="mc-chart-swatch"
                        style={{ background: chartHostColor(graph, host) }}
                        aria-hidden="true"
                      />
                      <span>
                        {host} ({count}){host === rootHost ? " · root" : ""}
                      </span>
                    </span>
                  </ToggleButton>
                );
              })}
              {hiddenHosts.size > 0 ? (
                <Button
                  variant="tertiary"
                  size="s"
                  label="Show all hosts"
                  onClick={() => setHiddenHosts(new Set<string>())}
                />
              ) : null}
            </Row>
          </Column>

          <div className="mc-chart-workspace">
            <div className="mc-chart-canvas-card">
              <GraphCanvas
                graph={graph}
                visibleGraph={visibleGraph}
                selectedNodeId={selectedNode?.id ?? null}
                selectedEdgeId={selectedEdge?.id ?? null}
                matchedNodeIds={matchedNodeIds}
                matchedEdgeIds={matchedEdgeIds}
                focusRequest={focusRequest}
                onSelectNode={(nodeId) =>
                  setSelection({ kind: "node", id: nodeId })
                }
                onSelectEdge={(edgeId) =>
                  setSelection({ kind: "edge", id: edgeId })
                }
                onClearSelection={() => setSelection(null)}
              />
              <Text
                id="mc-chart-canvas-instructions"
                textVariant="body-default-xs"
                onBackground="neutral-weak"
                style={{ overflowWrap: "anywhere" }}
              >
                Drag the background to pan. Scroll or use the zoom buttons to
                zoom; Fit and Reset adjust the view and layout. Drag a page
                node to reposition it, and click a page or link to inspect it.
                Keyboard: arrow keys pan, + and − zoom, 0 or F fits the view,
                Escape clears the selection. A plain-text page and link list is
                available below.
              </Text>
            </div>

            <aside className="mc-chart-details" aria-label="Chart details">
              {selectedNode ? (
                <Column gap="12" fillWidth>
                  <Row gap="8" vertical="center" wrap>
                    <Heading as="h3" textVariant="display-strong-xs">
                      Page details
                    </Heading>
                    {selectedNode.isRoot ? (
                      <Tag size="s" label="Root page" tone="brand" />
                    ) : null}
                  </Row>
                  <Text
                    textVariant="body-default-s"
                    style={{ overflowWrap: "anywhere", wordBreak: "break-word" }}
                  >
                    {selectedNode.url}
                  </Text>
                  <dl className="mc-chart-stats">
                    <div>
                      <dt>Host</dt>
                      <dd>{selectedNode.host}</dd>
                    </div>
                    <div>
                      <dt>Depth</dt>
                      <dd>
                        {selectedNode.depth === null
                          ? "—"
                          : String(selectedNode.depth)}
                      </dd>
                    </div>
                    <div>
                      <dt>Degree</dt>
                      <dd>{selectedNode.degree}</dd>
                    </div>
                    <div>
                      <dt>Inbound</dt>
                      <dd>{selectedNode.inbound}</dd>
                    </div>
                    <div>
                      <dt>Outbound</dt>
                      <dd>{selectedNode.outbound}</dd>
                    </div>
                  </dl>
                  <Row gap="8" wrap>
                    <Button
                      variant="secondary"
                      size="s"
                      label="Center on chart"
                      onClick={() => focusNodeOnChart(selectedNode.id)}
                    />
                    <Button
                      variant="tertiary"
                      size="s"
                      label="Clear selection"
                      onClick={() => setSelection(null)}
                    />
                  </Row>
                  <Column gap="8" fillWidth>
                    <Text textVariant="label-strong-s">
                      Outbound links ({outboundEntries.length})
                    </Text>
                    {outboundEntries.length === 0 ? (
                      <Text
                        textVariant="body-default-s"
                        onBackground="neutral-weak"
                      >
                        No outbound links recorded for this page.
                      </Text>
                    ) : (
                      <ul className="mc-chart-link-list">
                        {outboundEntries.map(({ edge, row }, index) => (
                          <li key={`${edge.id}-${index}`}>
                            <button
                              type="button"
                              className="mc-chart-link-button"
                              aria-pressed={
                                selection?.kind === "edge" &&
                                selection.id === edge.id
                              }
                              onClick={() =>
                                setSelection({ kind: "edge", id: edge.id })
                              }
                            >
                              <span className="mc-chart-link-target">
                                {row.targetUrl}
                              </span>
                              <span className="mc-chart-link-meta">
                                Anchor: {row.anchorText ? row.anchorText : "—"}{" "}
                                · Kind: {row.kind}
                                {row.classification === "external"
                                  ? " · external"
                                  : ""}
                              </span>
                            </button>
                          </li>
                        ))}
                      </ul>
                    )}
                  </Column>
                </Column>
              ) : selectedEdge ? (
                <Column gap="12" fillWidth>
                  <Heading as="h3" textVariant="display-strong-xs">
                    Link details
                  </Heading>
                  <Column gap="4" fillWidth>
                    <Text
                      textVariant="label-default-xs"
                      onBackground="neutral-weak"
                    >
                      Source
                    </Text>
                    <Text
                      textVariant="body-default-s"
                      style={{ overflowWrap: "anywhere", wordBreak: "break-word" }}
                    >
                      {selectedEdge.source}
                    </Text>
                  </Column>
                  <Column gap="4" fillWidth>
                    <Text
                      textVariant="label-default-xs"
                      onBackground="neutral-weak"
                    >
                      Target
                    </Text>
                    <Text
                      textVariant="body-default-s"
                      style={{ overflowWrap: "anywhere", wordBreak: "break-word" }}
                    >
                      {selectedEdge.target}
                    </Text>
                  </Column>
                  <dl className="mc-chart-stats">
                    <div>
                      <dt>Recorded links</dt>
                      <dd>{selectedEdge.count}</dd>
                    </div>
                    <div>
                      <dt>Kinds</dt>
                      <dd>{selectedEdge.kinds.join(", ")}</dd>
                    </div>
                  </dl>
                  <Column gap="4" fillWidth>
                    <Text textVariant="label-strong-s">Anchor text</Text>
                    <ul className="mc-chart-plain-list">
                      {selectedEdge.rows.map((row, index) => (
                        <li key={`${selectedEdge.id}-row-${index}`}>
                          {row.anchorText ? row.anchorText : "—"} ({row.kind}
                          {row.classification === "external"
                            ? ", external"
                            : ""}
                          )
                        </li>
                      ))}
                    </ul>
                  </Column>
                  <Row gap="8" wrap>
                    <Button
                      variant="secondary"
                      size="s"
                      label="Inspect source page"
                      onClick={() =>
                        setSelection({ kind: "node", id: selectedEdge.source })
                      }
                    />
                    <Button
                      variant="secondary"
                      size="s"
                      label="Inspect target page"
                      onClick={() =>
                        setSelection({ kind: "node", id: selectedEdge.target })
                      }
                    />
                    <Button
                      variant="tertiary"
                      size="s"
                      label="Clear selection"
                      onClick={() => setSelection(null)}
                    />
                  </Row>
                </Column>
              ) : (
                <Column gap="8" fillWidth>
                  <Heading as="h3" textVariant="display-strong-xs">
                    Page details
                  </Heading>
                  <Text
                    textVariant="body-default-s"
                    onBackground="neutral-weak"
                  >
                    Select a page node or link to inspect its URL, host, depth,
                    degree, and outbound links. The page and link list below
                    offers the same inspection with plain text controls.
                  </Text>
                </Column>
              )}
            </aside>
          </div>

          <section
            className="mc-chart-accessible"
            aria-label="Accessible page and link list"
          >
            <Row
              fillWidth
              gap="8"
              horizontal="between"
              vertical="center"
              wrap
            >
              <Heading as="h3" textVariant="display-strong-xs">
                Page and link list
              </Heading>
              <Row gap="8" wrap vertical="center">
                <Tag
                  size="s"
                  label={`${listNodes.length} page${
                    listNodes.length === 1 ? "" : "s"
                  }`}
                />
                <Tag
                  size="s"
                  label={`${listEdges.length} link${
                    listEdges.length === 1 ? "" : "s"
                  }`}
                />
              </Row>
            </Row>
            <Text textVariant="body-default-s" onBackground="neutral-weak">
              Plain-text fallback for the graph: every visible page and link is
              listed here with keyboard-accessible controls to focus pages and
              highlight links on the chart.
            </Text>

            {visibleGraph.nodes.length === 0 ? (
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                All hosts are hidden. Re-enable a host above to inspect pages.
              </Text>
            ) : searchResult.active && listNodes.length === 0 ? (
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                No pages match the current search or host filter.
              </Text>
            ) : (
              <Column fillWidth gap="16">
                <div className="mc-table-scroll mc-chart-table-scroll">
                  <table
                    id="mc-chart-pages-table"
                    aria-label="Chart pages"
                    style={tableStyle}
                  >
                    <thead>
                      <tr>
                        <th scope="col" style={thStyle}>Page URL</th>
                        <th scope="col" style={thStyle}>Host</th>
                        <th scope="col" style={thStyle}>Depth</th>
                        <th scope="col" style={thStyle}>Inbound</th>
                        <th scope="col" style={thStyle}>Outbound</th>
                        <th scope="col" style={thStyle}>Actions</th>
                      </tr>
                    </thead>
                    <tbody>
                      {listNodes.map((node) => {
                        const active =
                          selection?.kind === "node" &&
                          selection.id === node.id;
                        return (
                          <tr key={node.id}>
                            <td style={tdStyle}>
                              <span title={node.url} style={urlStyle}>
                                {node.url}
                              </span>
                              {node.isRoot ? (
                                <span className="mc-chart-inline-tag">
                                  {" "}
                                  Root
                                </span>
                              ) : null}
                            </td>
                            <td style={tdStyle}>{node.host}</td>
                            <td style={tdStyle}>
                              {node.depth === null ? "—" : node.depth}
                            </td>
                            <td style={tdStyle}>{node.inbound}</td>
                            <td style={tdStyle}>{node.outbound}</td>
                            <td style={tdStyle}>
                              <button
                                type="button"
                                className="mc-chart-action"
                                aria-label={`Focus page ${node.url} on chart`}
                                aria-pressed={active}
                                onClick={() => selectAndFocusNode(node.id)}
                              >
                                Focus
                              </button>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>

                <div className="mc-table-scroll mc-chart-table-scroll">
                  <table
                    id="mc-chart-links-table"
                    aria-label="Chart links"
                    style={tableStyle}
                  >
                    <thead>
                      <tr>
                        <th scope="col" style={thStyle}>Source URL</th>
                        <th scope="col" style={thStyle}>Target URL</th>
                        <th scope="col" style={thStyle}>Anchor text</th>
                        <th scope="col" style={thStyle}>Kind</th>
                        <th scope="col" style={thStyle}>Links</th>
                        <th scope="col" style={thStyle}>Actions</th>
                      </tr>
                    </thead>
                    <tbody>
                      {listEdges.map((edge) => {
                        const active =
                          selection?.kind === "edge" &&
                          selection.id === edge.id;
                        return (
                          <tr key={edge.id}>
                            <td style={tdStyle}>
                              <span title={edge.source} style={urlStyle}>
                                {edge.source}
                              </span>
                            </td>
                            <td style={tdStyle}>
                              <span title={edge.target} style={urlStyle}>
                                {edge.target}
                              </span>
                            </td>
                            <td style={tdStyle}>
                              {edge.rows.map((row, index) => (
                                <div key={`${edge.id}-anchor-${index}`} style={urlStyle}>
                                  {row.anchorText ? (
                                    row.anchorText
                                  ) : (
                                    <span
                                      aria-label="No anchor text"
                                      title="No anchor text"
                                    >
                                      —
                                    </span>
                                  )}
                                </div>
                              ))}
                            </td>
                            <td style={tdStyle}>{edge.kinds.join(", ")}</td>
                            <td style={tdStyle}>{edge.count}</td>
                            <td style={tdStyle}>
                              <button
                                type="button"
                                className="mc-chart-action"
                                aria-label={`Highlight link from ${edge.source} to ${edge.target}`}
                                aria-pressed={active}
                                onClick={() =>
                                  setSelection({ kind: "edge", id: edge.id })
                                }
                              >
                                Highlight
                              </button>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              </Column>
            )}
          </section>
        </>
      ) : null}
    </Column>
  );
}
