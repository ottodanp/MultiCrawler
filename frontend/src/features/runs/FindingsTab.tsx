"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Input,
  Row,
  Text,
  ToggleButton,
} from "@once-ui-system/core";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type {
  MatchQuery,
  MatchRow,
  ScanCoverage,
} from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { FindingRow } from "./FindingRow";
import { ScanCoverageBanner } from "./ScanCoverageBanner";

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
  minWidth: "64rem",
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

function coverageLimited(coverage: ScanCoverage): boolean {
  return (
    coverage.pages_scanned === 0 ||
    coverage.pages_partial > 0 ||
    coverage.scan_failed > 0
  );
}

function emptyStateCopy(
  coverage: ScanCoverage,
  hasFilters: boolean,
): { title: string; description: string } {
  if (coverage.pages_scanned === 0) {
    return {
      title: "Nothing scanned yet",
      description:
        "No pages have been scanned for matches yet. Only successful in-scope textual page responses (HTML, XHTML, XML, JSON, and plain text) are scanned; downloaded assets and binary responses are skipped.",
    };
  }
  if (hasFilters) {
    return {
      title: "No matching findings",
      description: coverageLimited(coverage)
        ? "No findings match the current pattern-set filter or search. Scan coverage is also partial or incomplete, so matches may be missing."
        : "No findings match the current pattern-set filter or search. All scanned pages were checked for the active filter.",
    };
  }
  if (coverageLimited(coverage)) {
    return {
      title: "No matches found in partial coverage",
      description: `Coverage is partial or incomplete (${coverage.pages_partial} partial page scan(s), ${coverage.scan_failed} failed scan(s)), so matches may be missing. No matches were found in the pages that were checked.`,
    };
  }
  return {
    title: "No matches found",
    description:
      "All scanned pages were checked and none matched the saved pattern sets.",
  };
}

export interface FindingsTabProps {
  runId: string;
}

export function FindingsTab({ runId }: FindingsTabProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const [patternSetFilter, setPatternSetFilter] = useState("");
  const [searchInput, setSearchInput] = useState("");
  const [debouncedSearch, setDebouncedSearch] = useState("");
  const [rows, setRows] = useState<MatchRow[]>([]);
  const [coverage, setCoverage] = useState<ScanCoverage | null>(null);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [configError, setConfigError] = useState<string | null>(null);
  const [configReloadToken, setConfigReloadToken] = useState(0);
  const [reloadToken, setReloadToken] = useState(0);
  const requestIdRef = useRef(0);

  const config = state.runConfigs[runId] ?? null;
  const matchesSeq = state.runDataSeq[runId]?.matches ?? 0;
  const lastHandledSeqRef = useRef(matchesSeq);

  useEffect(() => {
    if (config) {
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const result = await api.getRunConfig(runId);
        if (cancelled) {
          return;
        }
        dispatch({ type: "run_config_loaded", runId, config: result });
        setConfigError(null);
      } catch (caught: unknown) {
        if (cancelled) {
          return;
        }
        setConfigError(describeError(caught));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [api, config, configReloadToken, dispatch, runId]);

  function retryConfig() {
    setConfigError(null);
    setConfigReloadToken((current) => current + 1);
  }

  useEffect(() => {
    const next = searchInput.trim();
    if (next === debouncedSearch) {
      return;
    }
    const timer = setTimeout(() => {
      setRows([]);
      setCoverage(null);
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
        const query: MatchQuery = {};
        if (patternSetFilter) {
          query.pattern_set = patternSetFilter;
        }
        if (debouncedSearch) {
          query.search = debouncedSearch;
        }
        const page = await api.listRunMatches(runId, query);
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setRows(page.items);
        setCoverage(page.coverage);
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
  }, [api, debouncedSearch, patternSetFilter, reloadToken, runId]);

  useEffect(() => {
    if (matchesSeq <= lastHandledSeqRef.current) {
      return;
    }
    const targetSeq = matchesSeq;
    const timer = setTimeout(() => {
      lastHandledSeqRef.current = targetSeq;
      setRows([]);
      setCoverage(null);
      setNextCursor(null);
      setError(null);
      setLoading(true);
      setLoadingMore(false);
      setReloadToken((current) => current + 1);
    }, REFETCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [matchesSeq]);

  async function loadMore() {
    if (!nextCursor || loading || loadingMore) {
      return;
    }
    const requestId = requestIdRef.current;
    setLoadingMore(true);
    setError(null);
    try {
      const query: MatchQuery = { cursor: nextCursor };
      if (patternSetFilter) {
        query.pattern_set = patternSetFilter;
      }
      if (debouncedSearch) {
        query.search = debouncedSearch;
      }
      const page = await api.listRunMatches(runId, query);
      if (requestId !== requestIdRef.current) {
        return;
      }
      setRows((current) => [...current, ...page.items]);
      setCoverage(page.coverage);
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
    setCoverage(null);
    setNextCursor(null);
    setError(null);
    setLoading(true);
    setLoadingMore(false);
    setReloadToken((current) => current + 1);
  }

  function handlePatternSetChange(next: string) {
    if (next === patternSetFilter) {
      return;
    }
    setRows([]);
    setCoverage(null);
    setNextCursor(null);
    setError(null);
    setLoading(true);
    setLoadingMore(false);
    setPatternSetFilter(next);
  }

  const patternSetNames = config
    ? [...new Set(config.pattern_sets.map((set) => set.name))]
    : [];
  const hasFilters = patternSetFilter !== "" || debouncedSearch !== "";
  const emptyState =
    coverage && !loading && !error && rows.length === 0
      ? emptyStateCopy(coverage, hasFilters)
      : null;

  return (
    <Column fillWidth gap="16">
      <Input
        id="findings-search"
        label="Search findings"
        placeholder="Search URL, host, pattern, match, or context"
        value={searchInput}
        onChange={(event) => setSearchInput(event.target.value)}
      />

      {configError ? (
        <Row gap="8" wrap vertical="center">
          <Text textVariant="body-default-xs" onBackground="warning-medium">
            Could not load pattern-set filter options: {configError}
          </Text>
          <Button
            variant="secondary"
            size="s"
            label="Retry filter options"
            aria-label="Retry filter options"
            onClick={retryConfig}
          />
        </Row>
      ) : null}

      {patternSetNames.length > 0 ? (
        <Row gap="4" wrap role="group" aria-label="Pattern set filter">
          <ToggleButton
            label="All pattern sets"
            selected={patternSetFilter === ""}
            onClick={() => handlePatternSetChange("")}
          />
          {patternSetNames.map((name) => (
            <ToggleButton
              key={name}
              label={name}
              selected={patternSetFilter === name}
              onClick={() => handlePatternSetChange(name)}
            />
          ))}
        </Row>
      ) : null}

      <ScanCoverageBanner coverage={coverage} />

      {error ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load findings"
            description={error}
          />
          <Row>
            <Button variant="secondary" label="Retry" onClick={retry} />
          </Row>
        </Column>
      ) : null}

      {loading && rows.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading findings…
        </Text>
      ) : null}

      {emptyState ? (
        <Column
          fillWidth
          background="page"
          border
          radius="l"
          padding="20"
          gap="8"
        >
          <Heading as="h3" textVariant="display-strong-xs">
            {emptyState.title}
          </Heading>
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            {emptyState.description}
          </Text>
        </Column>
      ) : null}

      {rows.length > 0 ? (
        <Column fillWidth gap="12">
          <div style={tableWrapperStyle}>
            <table aria-label="Findings" style={tableStyle}>
              <thead>
                <tr>
                  <th scope="col" style={thStyle}>Pattern set</th>
                  <th scope="col" style={thStyle}>Pattern</th>
                  <th scope="col" style={thStyle}>Kind</th>
                  <th scope="col" style={thStyle}>URL</th>
                  <th scope="col" style={thStyle}>Host</th>
                  <th scope="col" style={thStyle}>Match</th>
                  <th scope="col" style={thStyle}>Context</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((row, index) => (
                  <FindingRow
                    key={`${row.url}-${row.pattern}-${row.match}-${index}`}
                    row={row}
                  />
                ))}
              </tbody>
            </table>
          </div>

          <Row fillWidth horizontal="between" vertical="center" gap="8" wrap>
            <Text textVariant="body-default-s" onBackground="neutral-weak">
              {nextCursor
                ? `${rows.length} finding${rows.length === 1 ? "" : "s"} loaded`
                : "End of list — all matching findings are loaded."}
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
