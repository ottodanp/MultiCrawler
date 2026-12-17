"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Input,
  Row,
  Text,
} from "@once-ui-system/core";
import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { LinkClassification, LinkQuery, LinkRow } from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { isTerminalRunState } from "@/lib/store/event-reducer";
import { LinkClassificationTabs } from "./LinkClassificationTabs";

const SEARCH_DEBOUNCE_MS = 250;
// Strictly shorter than the contract's 250 ms event coalescing window so a
// sustained run_data_changed stream cannot starve refetches.
const REFETCH_DEBOUNCE_MS = 120;

const tableWrapperStyle: CSSProperties = {
  overflowX: "auto",
  maxWidth: "100%",
};

const tableStyle: CSSProperties = {
  width: "100%",
  minWidth: "56rem",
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

function capitalize(value: string): string {
  return value.charAt(0).toUpperCase() + value.slice(1);
}

function emptyStateCopy(
  classification: LinkClassification,
  hasSearch: boolean,
  isTerminal: boolean,
): string {
  if (hasSearch) {
    return `No ${classification} links match the current search.`;
  }
  if (classification === "excluded") {
    return "No excluded links recorded. Excluding a subdomain moves link edges from or to that host into links/excluded.csv; committed raw and mirror files stay on disk and are labeled excluded.";
  }
  if (isTerminal) {
    return `This run finished without recorded ${classification} links. URL include/exclude patterns or robots.txt rules may have skipped pages, so zero links does not always mean zero pages were reachable.`;
  }
  return `No ${classification} links recorded yet.`;
}

export interface LinksTabProps {
  runId: string;
}

export function LinksTab({ runId }: LinksTabProps) {
  const api = useMultiCrawlerApi();
  const { state } = useAppStore();
  const [classification, setClassification] =
    useState<LinkClassification>("internal");
  const [searchInput, setSearchInput] = useState("");
  const [debouncedSearch, setDebouncedSearch] = useState("");
  const [rows, setRows] = useState<LinkRow[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const requestIdRef = useRef(0);

  const run = state.runs.find((candidate) => candidate.run_id === runId) ?? null;
  const isTerminal = run !== null && isTerminalRunState(run.state);
  const linksSeq = state.runDataSeq[runId]?.links ?? 0;
  const lastHandledSeqRef = useRef(linksSeq);

  useEffect(() => {
    const next = searchInput.trim();
    if (next === debouncedSearch) {
      return;
    }
    const timer = setTimeout(() => {
      setRows([]);
      setNextCursor(null);
      setError(null);
      setLoading(true);
      setLoadingMore(false);
      setDebouncedSearch(next);
    }, SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [searchInput, debouncedSearch]);

  useEffect(() => {
    let cancelled = false;
    const requestId = ++requestIdRef.current;
    (async () => {
      try {
        const query: LinkQuery = { classification };
        if (debouncedSearch) {
          query.search = debouncedSearch;
        }
        const page = await api.listRunLinks(runId, query);
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setRows(page.items);
        setNextCursor(page.next_cursor);
        setError(null);
      } catch (caught: unknown) {
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setError(describeError(caught));
      } finally {
        if (!cancelled && requestId === requestIdRef.current) {
          setLoading(false);
          setLoadingMore(false);
        }
      }
    })();
    return () => {
      cancelled = true;
      requestIdRef.current += 1;
    };
  }, [api, classification, debouncedSearch, reloadToken, runId]);

  useEffect(() => {
    if (linksSeq <= lastHandledSeqRef.current) {
      return;
    }
    const targetSeq = linksSeq;
    const timer = setTimeout(() => {
      lastHandledSeqRef.current = targetSeq;
      setRows([]);
      setNextCursor(null);
      setError(null);
      setLoading(true);
      setLoadingMore(false);
      const requestId = ++requestIdRef.current;
      void (async () => {
        try {
          const query: LinkQuery = { classification };
          if (debouncedSearch) {
            query.search = debouncedSearch;
          }
          const page = await api.listRunLinks(runId, query);
          if (requestId !== requestIdRef.current) {
            return;
          }
          setRows(page.items);
          setNextCursor(page.next_cursor);
          setError(null);
        } catch (caught: unknown) {
          if (requestId !== requestIdRef.current) {
            return;
          }
          setError(describeError(caught));
        } finally {
          if (requestId === requestIdRef.current) {
            setLoading(false);
            setLoadingMore(false);
          }
        }
      })();
    }, REFETCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [api, classification, debouncedSearch, linksSeq, runId]);

  async function loadMore() {
    if (!nextCursor || loading || loadingMore) {
      return;
    }
    const requestId = requestIdRef.current;
    setLoadingMore(true);
    setError(null);
    try {
      const query: LinkQuery = {
        classification,
        cursor: nextCursor,
      };
      if (debouncedSearch) {
        query.search = debouncedSearch;
      }
      const page = await api.listRunLinks(runId, query);
      if (requestId !== requestIdRef.current) {
        return;
      }
      setRows((current) => [...current, ...page.items]);
      setNextCursor(page.next_cursor);
    } catch (caught: unknown) {
      if (requestId === requestIdRef.current) {
        setError(describeError(caught));
      }
    } finally {
      if (requestId === requestIdRef.current) {
        setLoadingMore(false);
      }
    }
  }

  function retry() {
    setRows([]);
    setNextCursor(null);
    setError(null);
    setLoading(true);
    setReloadToken((current) => current + 1);
  }

  function handleClassificationChange(next: LinkClassification) {
    if (next === classification) {
      return;
    }
    setRows([]);
    setNextCursor(null);
    setError(null);
    setLoading(true);
    setLoadingMore(false);
    setClassification(next);
  }

  const hasSearch = debouncedSearch.length > 0;
  const showExclusionReason = classification === "excluded";

  return (
    <Column fillWidth gap="16">
      <Input
        id="links-search"
        label="Search links"
        placeholder="Search source, target, or anchor text"
        value={searchInput}
        onChange={(event) => setSearchInput(event.target.value)}
      />

      <LinkClassificationTabs
        value={classification}
        onChange={handleClassificationChange}
      />

      {classification === "external" ? (
        <Feedback
          tone="info"
          title="External links"
          description="External links are recorded only and are never fetched."
        />
      ) : null}
      {classification === "excluded" ? (
        <Feedback
          tone="info"
          title="Excluded links"
          description="Excluded rows include edges from or to excluded hosts; they move to links/excluded.csv when a host is excluded."
        />
      ) : null}

      {error ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load links"
            description={error}
          />
          <Row>
            <Button variant="secondary" label="Retry" onClick={retry} />
          </Row>
        </Column>
      ) : null}

      {loading && rows.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading links…
        </Text>
      ) : null}

      {!loading && !error && rows.length === 0 ? (
        <Column
          fillWidth
          background="page"
          border
          radius="l"
          padding="20"
          gap="8"
        >
          <Heading as="h3" textVariant="display-strong-xs">
            No {capitalize(classification)} links
          </Heading>
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            {emptyStateCopy(classification, hasSearch, isTerminal)}
          </Text>
        </Column>
      ) : null}

      {rows.length > 0 ? (
        <Column fillWidth gap="12">
          <div style={tableWrapperStyle}>
            <table
              aria-label={`${capitalize(classification)} links`}
              style={tableStyle}
            >
              <thead>
                <tr>
                  <th scope="col" style={thStyle}>Source URL</th>
                  <th scope="col" style={thStyle}>Target URL</th>
                  <th scope="col" style={thStyle}>Anchor text</th>
                  <th scope="col" style={thStyle}>Kind</th>
                  <th scope="col" style={thStyle}>Source depth</th>
                  {showExclusionReason ? (
                    <th scope="col" style={thStyle}>Exclusion reason</th>
                  ) : null}
                </tr>
              </thead>
              <tbody>
                {rows.map((row, index) => (
                  <tr key={`${row.source_url}-${row.target_url}-${index}`}>
                    <td style={tdStyle}>
                      <span title={row.source_url} style={urlStyle}>
                        {row.source_url}
                      </span>
                    </td>
                    <td style={tdStyle}>
                      <span title={row.target_url} style={urlStyle}>
                        {row.target_url}
                      </span>
                    </td>
                    <td style={tdStyle}>
                      {row.anchor_text ? (
                        <Text as="span" textVariant="body-default-s">
                          {row.anchor_text}
                        </Text>
                      ) : (
                        <span aria-label="No anchor text" title="No anchor text">
                          —
                        </span>
                      )}
                    </td>
                    <td style={tdStyle}>
                      <Text as="span" textVariant="code-default-s">
                        {row.kind}
                      </Text>
                    </td>
                    <td style={tdStyle}>
                      <Text as="span" textVariant="body-default-s">
                        {row.source_depth}
                      </Text>
                    </td>
                    {showExclusionReason ? (
                      <td style={tdStyle}>
                        <Text as="span" textVariant="code-default-s">
                          {row.exclusion_reason ?? "—"}
                        </Text>
                      </td>
                    ) : null}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>

          <Row fillWidth horizontal="between" vertical="center" gap="8" wrap>
            <Text textVariant="body-default-s" onBackground="neutral-weak">
              {nextCursor
                ? `${rows.length} link${rows.length === 1 ? "" : "s"} loaded`
                : "End of list — all matching links are loaded."}
            </Text>
            {nextCursor ? (
              <Button
                variant="secondary"
                label="Load more"
                aria-label="Load more"
                loading={loadingMore}
                disabled={loadingMore || loading}
                onClick={() => {
                  void loadMore();
                }}
              />
            ) : null}
          </Row>
        </Column>
      ) : null}
    </Column>
  );
}
