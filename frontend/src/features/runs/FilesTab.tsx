"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Row,
  Tag,
  Text,
  useToast,
} from "@once-ui-system/core";
import {
  Fragment,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { FileEntry, FileListing } from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";

// Strictly shorter than the contract's 250 ms event coalescing window so a
// sustained run_data_changed stream cannot starve refetches.
const REFETCH_DEBOUNCE_MS = 120;

const tableWrapperStyle: CSSProperties = {
  overflowX: "auto",
  maxWidth: "100%",
};

const tableStyle: CSSProperties = {
  width: "100%",
  minWidth: "34rem",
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

const nameStyle: CSSProperties = {
  overflowWrap: "anywhere",
  wordBreak: "break-word",
};

export function formatFileSize(bytes: number | null): string {
  if (bytes === null || !Number.isFinite(bytes) || bytes < 0) {
    return "—";
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  return `${value.toFixed(1)} ${units[unitIndex]}`;
}

export interface FilesTabProps {
  runId: string;
}

export function FilesTab({ runId }: FilesTabProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const { addToast } = useToast();
  const [currentDirectory, setCurrentDirectory] = useState("");
  const [listing, setListing] = useState<FileListing | null>(null);
  const [rootListing, setRootListing] = useState<FileListing | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [configError, setConfigError] = useState<string | null>(null);
  const [configReloadToken, setConfigReloadToken] = useState(0);
  const [reloadToken, setReloadToken] = useState(0);
  const [pendingFolder, setPendingFolder] = useState<"saved" | "mirror" | null>(
    null,
  );
  const requestIdRef = useRef(0);

  const config = state.runConfigs[runId] ?? null;
  const filesSeq = state.runDataSeq[runId]?.files ?? 0;
  const lastHandledSeqRef = useRef(filesSeq);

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
    let cancelled = false;
    const requestId = ++requestIdRef.current;
    (async () => {
      try {
        const result = currentDirectory
          ? await api.listRunFiles(runId, currentDirectory)
          : await api.listRunFiles(runId);
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setListing(result);
        if (currentDirectory === "") {
          setRootListing(result);
        }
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
  }, [api, currentDirectory, reloadToken, runId]);

  useEffect(() => {
    if (filesSeq <= lastHandledSeqRef.current) {
      return;
    }
    const targetSeq = filesSeq;
    const timer = setTimeout(() => {
      lastHandledSeqRef.current = targetSeq;
      setError(null);
      setLoading(true);
      setReloadToken((current) => current + 1);
    }, REFETCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [filesSeq]);

  function navigateTo(directory: string) {
    if (directory === currentDirectory) {
      return;
    }
    setListing(null);
    setError(null);
    setLoading(true);
    setCurrentDirectory(directory);
  }

  function openDirectory(entry: FileEntry) {
    const next = currentDirectory
      ? `${currentDirectory}/${entry.name}`
      : entry.name;
    navigateTo(next);
  }

  function goUp() {
    if (!currentDirectory) {
      return;
    }
    const parts = currentDirectory.split("/");
    parts.pop();
    navigateTo(parts.join("/"));
  }

  function retry() {
    setError(null);
    setLoading(true);
    setReloadToken((current) => current + 1);
  }

  async function openFolder(subpath: "saved" | "mirror") {
    if (pendingFolder !== null) {
      return;
    }
    setPendingFolder(subpath);
    try {
      await api.openRunFolder(runId, subpath);
    } catch (caught: unknown) {
      addToast({
        tone: "danger",
        message: `Could not open folder: ${describeError(caught)}`,
        duration: 10000,
      });
    } finally {
      setPendingFolder(null);
    }
  }

  const saveEnabled = config?.save_raw_responses === true;
  const mirrorEnabled = config?.mirror_site === true;
  const rootEntries = rootListing?.entries ?? [];
  const hasSavedDirectory =
    rootListing?.missing === false &&
    rootEntries.some(
      (entry) => entry.name === "saved" && entry.kind === "directory",
    );
  const hasMirrorDirectory =
    rootListing?.missing === false &&
    rootEntries.some(
      (entry) => entry.name === "mirror" && entry.kind === "directory",
    );
  const currentRoot = currentDirectory.split("/")[0] ?? "";
  const savedMissingHere =
    currentRoot === "saved" && listing?.missing === true;
  const mirrorMissingHere =
    currentRoot === "mirror" && listing?.missing === true;
  const canOpenSaved =
    saveEnabled && hasSavedDirectory && !savedMissingHere;
  const canOpenMirror =
    mirrorEnabled && hasMirrorDirectory && !mirrorMissingHere;

  const segments = currentDirectory ? currentDirectory.split("/") : [];
  const locationLabel = currentDirectory || "run folder";

  return (
    <Column fillWidth gap="16">
      <Row
        fillWidth
        horizontal="between"
        vertical="center"
        gap="8"
        wrap
      >
        <Row gap="4" vertical="center" wrap>
          <Button
            variant={currentDirectory === "" ? "secondary" : "tertiary"}
            size="s"
            label="Run folder"
            onClick={() => navigateTo("")}
          />
          {segments.map((segment, index) => {
            const path = segments.slice(0, index + 1).join("/");
            const isCurrent = index === segments.length - 1;
            return (
              <Fragment key={path}>
                <Text textVariant="body-default-s" onBackground="neutral-weak">
                  /
                </Text>
                <Button
                  variant={isCurrent ? "secondary" : "tertiary"}
                  size="s"
                  label={segment}
                  onClick={() => navigateTo(path)}
                />
              </Fragment>
            );
          })}
        </Row>
        {currentDirectory ? (
          <Button
            variant="secondary"
            size="s"
            label="Up one folder"
            aria-label="Up one folder"
            onClick={goUp}
          />
        ) : null}
      </Row>

      {configError ? (
        <Row gap="8" wrap vertical="center">
          <Text textVariant="body-default-xs" onBackground="warning-medium">
            Could not load output settings: {configError}
          </Text>
          <Button
            variant="secondary"
            size="s"
            label="Retry output settings"
            aria-label="Retry output settings"
            onClick={retryConfig}
          />
        </Row>
      ) : null}

      <Row gap="8" wrap vertical="center">
        {config ? (
          <>
            <Tag
              size="s"
              label={`Save raw responses: ${saveEnabled ? "On" : "Off"}`}
              tone={saveEnabled ? "brand" : "neutral"}
            />
            <Tag
              size="s"
              label={`Mirror site: ${mirrorEnabled ? "On" : "Off"}`}
              tone={mirrorEnabled ? "brand" : "neutral"}
            />
          </>
        ) : null}
        {canOpenSaved ? (
          <Button
            variant="secondary"
            prefixIcon="folder"
            label="Open saved folder"
            aria-label="Open saved folder"
            loading={pendingFolder === "saved"}
            disabled={pendingFolder !== null}
            onClick={() => {
              void openFolder("saved");
            }}
          />
        ) : null}
        {canOpenMirror ? (
          <Button
            variant="secondary"
            prefixIcon="folder"
            label="Open mirror folder"
            aria-label="Open mirror folder"
            loading={pendingFolder === "mirror"}
            disabled={pendingFolder !== null}
            onClick={() => {
              void openFolder("mirror");
            }}
          />
        ) : null}
      </Row>

      {error ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load files"
            description={error}
          />
          <Row>
            <Button variant="secondary" label="Retry" onClick={retry} />
          </Row>
        </Column>
      ) : null}

      {loading && !listing ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading files…
        </Text>
      ) : null}

      {listing && listing.missing ? (
        <Column
          fillWidth
          background="page"
          border
          radius="l"
          padding="20"
          gap="8"
        >
          <Heading as="h3" textVariant="display-strong-xs">
            Folder missing
          </Heading>
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            The {listing.directory || "run"} folder is missing from this run
            directory. It is created only when the run writes output there.
          </Text>
          {currentDirectory ? (
            <Row>
              <Button
                variant="secondary"
                label="Back to run folder"
                onClick={() => navigateTo("")}
              />
            </Row>
          ) : null}
        </Column>
      ) : null}

      {listing && !listing.missing ? (
        <Column fillWidth gap="12">
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            {listing.total_files} file
            {listing.total_files === 1 ? "" : "s"},{" "}
            {formatFileSize(listing.total_bytes)} in {locationLabel}
          </Text>

          {listing.entries.length === 0 ? (
            <Column
              fillWidth
              background="page"
              border
              radius="l"
              padding="20"
              gap="8"
            >
              <Heading as="h3" textVariant="display-strong-xs">
                This folder is empty
              </Heading>
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                No files or subfolders have been written to {locationLabel} yet.
              </Text>
            </Column>
          ) : (
            <div style={tableWrapperStyle}>
              <table
                aria-label={`Files in ${locationLabel}`}
                style={tableStyle}
              >
                <thead>
                  <tr>
                    <th scope="col" style={thStyle}>Name</th>
                    <th scope="col" style={thStyle}>Kind</th>
                    <th scope="col" style={thStyle}>Size</th>
                    <th scope="col" style={thStyle}>Excluded</th>
                  </tr>
                </thead>
                <tbody>
                  {listing.entries.map((entry) => (
                    <tr key={`${entry.kind}-${entry.name}`}>
                      <td style={tdStyle}>
                        {entry.kind === "directory" ? (
                          <Button
                            type="button"
                            variant="tertiary"
                            size="s"
                            label={entry.name}
                            aria-label={`Open folder ${entry.name}`}
                            onClick={() => openDirectory(entry)}
                          />
                        ) : (
                          <span title={entry.name} style={nameStyle}>
                            {entry.name}
                          </span>
                        )}
                      </td>
                      <td style={tdStyle}>
                        <Text as="span" textVariant="code-default-s">
                          {entry.kind}
                        </Text>
                      </td>
                      <td style={tdStyle}>
                        <span
                          title={
                            entry.size_bytes === null
                              ? undefined
                              : `${entry.size_bytes} bytes`
                          }
                        >
                          {formatFileSize(entry.size_bytes)}
                        </span>
                      </td>
                      <td style={tdStyle}>
                        {entry.excluded ? (
                          <Tag size="s" label="Excluded" tone="warning" />
                        ) : (
                          <span aria-label="Not excluded">—</span>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}

          <Text textVariant="body-default-xs" onBackground="neutral-weak">
            File contents are never displayed in the app. Open the saved or
            mirror folder to inspect the files.
          </Text>
        </Column>
      ) : null}
    </Column>
  );
}
