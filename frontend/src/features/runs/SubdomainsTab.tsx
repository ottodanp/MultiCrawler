"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Row,
  Tag,
  Text,
} from "@once-ui-system/core";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { SubdomainList, SubdomainRecord } from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { isTerminalRunState } from "@/lib/store/event-reducer";
import { ExcludeSubdomainDialog } from "./ExcludeSubdomainDialog";

// Strictly shorter than the contract's 250 ms event coalescing window so a
// sustained run_data_changed stream cannot starve refetches.
const REFETCH_DEBOUNCE_MS = 120;

const tableWrapperStyle: CSSProperties = {
  overflowX: "auto",
  maxWidth: "100%",
};

const tableStyle: CSSProperties = {
  width: "100%",
  minWidth: "38rem",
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
  verticalAlign: "middle",
};

const hostStyle: CSSProperties = {
  display: "inline-block",
  maxWidth: "16rem",
  overflow: "hidden",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
  verticalAlign: "bottom",
};

function HostCell({ host }: { host: string }) {
  return (
    <span title={host} style={hostStyle}>
      {host}
    </span>
  );
}

export interface SubdomainsTabProps {
  runId: string;
}

export function SubdomainsTab({ runId }: SubdomainsTabProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const [data, setData] = useState<SubdomainList | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [excludeHost, setExcludeHost] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const requestIdRef = useRef(0);

  const run = state.runs.find((candidate) => candidate.run_id === runId) ?? null;
  const isTerminal = run !== null && isTerminalRunState(run.state);
  const dataSeq = state.runDataSeq[runId]?.subdomains ?? 0;
  const lastHandledSeqRef = useRef(dataSeq);

  useEffect(() => {
    let cancelled = false;
    const requestId = ++requestIdRef.current;
    (async () => {
      try {
        const result = await api.listRunSubdomains(runId);
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setData(result);
        setError(null);
      } catch (caught: unknown) {
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setError(describeError(caught));
      } finally {
        if (!cancelled && requestId === requestIdRef.current) {
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
      requestIdRef.current += 1;
    };
  }, [api, reloadToken, runId]);

  useEffect(() => {
    if (dataSeq <= lastHandledSeqRef.current) {
      return;
    }
    const targetSeq = dataSeq;
    const timer = setTimeout(() => {
      lastHandledSeqRef.current = targetSeq;
      const requestId = ++requestIdRef.current;
      void (async () => {
        try {
          const result = await api.listRunSubdomains(runId);
          if (requestId !== requestIdRef.current) {
            return;
          }
          setData(result);
          setError(null);
        } catch (caught: unknown) {
          if (requestId !== requestIdRef.current) {
            return;
          }
          setError(describeError(caught));
        } finally {
          if (requestId === requestIdRef.current) {
            setLoading(false);
          }
        }
      })();
    }, REFETCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [api, dataSeq, runId]);

  function handleExcluded(record: SubdomainRecord) {
    // Invalidate any list request that started before exclude_subdomain
    // committed so its response cannot move the host back to Active. Its
    // finally block also skips clearing loading, so clear it here.
    requestIdRef.current += 1;
    setLoading(false);
    setData((current) => {
      if (!current) {
        return current;
      }
      return {
        active: current.active.filter((item) => item.host !== record.host),
        excluded: [
          ...current.excluded.filter((item) => item.host !== record.host),
          record,
        ],
      };
    });
    dispatch({ type: "host_excluded", runId, host: record.host });
    setExcludeHost(null);
  }

  function retry() {
    setError(null);
    setLoading(true);
    setReloadToken((current) => current + 1);
  }

  const active = data?.active ?? [];
  const excluded = data?.excluded ?? [];
  const isEmpty =
    data !== null && active.length === 0 && excluded.length === 0 && !loading && !error;

  return (
    <Column fillWidth gap="20">
      {loading && !data ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading subdomains…
        </Text>
      ) : null}

      {error ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load subdomains"
            description={error}
          />
          <Row>
            <Button variant="secondary" label="Retry" onClick={retry} />
          </Row>
        </Column>
      ) : null}

      {isEmpty ? (
        <Column
          fillWidth
          background="page"
          border
          radius="l"
          padding="20"
          gap="8"
        >
          <Heading as="h3" textVariant="display-strong-xs">
            No subdomains discovered yet
          </Heading>
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Subdomains appear here as in-scope hosts are discovered. Excluding a
            non-root subdomain stops its work and moves its link edges to
            links/excluded.csv.
          </Text>
        </Column>
      ) : null}

      {data && !isEmpty ? (
        <>
          <Column fillWidth gap="8">
            <Row
              fillWidth
              horizontal="between"
              vertical="center"
              gap="8"
              wrap
            >
              <Heading as="h3" textVariant="display-strong-xs">
                Active subdomains
              </Heading>
              <Tag size="s" label={`${active.length} active`} />
            </Row>
            {active.length === 0 ? (
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                No active subdomains.
              </Text>
            ) : (
              <div style={tableWrapperStyle}>
                <table aria-label="Active subdomains" style={tableStyle}>
                  <thead>
                    <tr>
                      <th scope="col" style={thStyle}>Host</th>
                      <th scope="col" style={thStyle}>Discovered URLs</th>
                      <th scope="col" style={thStyle}>Crawled URLs</th>
                      <th scope="col" style={thStyle}>Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {active.map((record) => (
                      <tr key={record.host}>
                        <td style={tdStyle}>
                          <HostCell host={record.host} />
                        </td>
                        <td style={tdStyle}>
                          <Text as="span" textVariant="body-default-s">
                            {record.discovered_urls}
                          </Text>
                        </td>
                        <td style={tdStyle}>
                          <Text as="span" textVariant="body-default-s">
                            {record.crawled_urls}
                          </Text>
                        </td>
                        <td style={tdStyle}>
                          {record.is_root ? (
                            <Tag size="s" label="Root host" tone="brand" />
                          ) : (
                            <Button
                              variant="secondary"
                              tone="danger"
                              size="s"
                              label="Exclude"
                              disabled={isTerminal}
                              onClick={() => setExcludeHost(record.host)}
                            />
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </Column>

          <Column fillWidth gap="8">
            <Row
              fillWidth
              horizontal="between"
              vertical="center"
              gap="8"
              wrap
            >
              <Heading as="h3" textVariant="display-strong-xs">
                Excluded
              </Heading>
              <Tag size="s" label={`${excluded.length} excluded`} />
            </Row>
            {excluded.length === 0 ? (
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                No hosts excluded from this run.
              </Text>
            ) : (
              <div style={tableWrapperStyle}>
                <table aria-label="Excluded subdomains" style={tableStyle}>
                  <thead>
                    <tr>
                      <th scope="col" style={thStyle}>Host</th>
                      <th scope="col" style={thStyle}>Discovered URLs</th>
                      <th scope="col" style={thStyle}>Crawled URLs</th>
                      <th scope="col" style={thStyle}>Excluded at</th>
                    </tr>
                  </thead>
                  <tbody>
                    {excluded.map((record) => (
                      <tr key={record.host}>
                        <td style={tdStyle}>
                          <HostCell host={record.host} />
                        </td>
                        <td style={tdStyle}>
                          <Text as="span" textVariant="body-default-s">
                            {record.discovered_urls}
                          </Text>
                        </td>
                        <td style={tdStyle}>
                          <Text as="span" textVariant="body-default-s">
                            {record.crawled_urls}
                          </Text>
                        </td>
                        <td style={tdStyle}>
                          <Text as="span" textVariant="body-default-s">
                            {record.excluded_at ?? "—"}
                          </Text>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </Column>
        </>
      ) : null}

      {excludeHost ? (
        <ExcludeSubdomainDialog
          key={excludeHost}
          runId={runId}
          host={excludeHost}
          open
          onClose={() => setExcludeHost(null)}
          onExcluded={handleExcluded}
        />
      ) : null}
    </Column>
  );
}
