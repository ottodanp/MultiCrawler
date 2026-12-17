"use client";

import { Button, Column, Feedback, Row, Tag, Text } from "@once-ui-system/core";
import {
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import type { LogEntry } from "@/lib/ipc/types";
import { LOG_RING_CAPACITY } from "@/lib/store/event-reducer";

export interface LogPanelProps {
  entries: readonly LogEntry[];
  onLoadOlder?: () => void;
  hasOlder?: boolean;
  loadingOlder?: boolean;
  error?: string | null;
  onRetry?: () => void;
  maxEntries?: number;
}

const BOTTOM_THRESHOLD = 8;

function levelTone(level: LogEntry["level"]): "neutral" | "info" | "warning" | "danger" {
  switch (level) {
    case "warn":
      return "warning";
    case "error":
      return "danger";
    case "info":
      return "info";
    default:
      return "neutral";
  }
}

function bottomScrollTop(element: HTMLElement): number {
  return Math.max(0, element.scrollHeight - element.clientHeight);
}

const scrollStyle: CSSProperties = {
  maxHeight: "22rem",
  overflowY: "auto",
  padding: "var(--static-space-8)",
  border: "1px solid var(--neutral-border-alpha-medium)",
  borderRadius: "var(--radius-m, 12px)",
  background: "var(--page-background)",
};

export function LogPanel({
  entries,
  onLoadOlder,
  hasOlder = false,
  loadingOlder = false,
  error = null,
  onRetry,
  maxEntries = LOG_RING_CAPACITY,
}: LogPanelProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [pendingNewLines, setPendingNewLines] = useState(0);
  const [atBottom, setAtBottom] = useState(true);
  // null means follow the newest entries; a number is the start index of an
  // explicitly paged window over retained loaded entries.
  const [windowStart, setWindowStart] = useState<number | null>(null);
  const [scrollNonce, setScrollNonce] = useState(0);
  const followTailRef = useRef(true);
  const previousSeqsRef = useRef<Set<number>>(new Set());
  const previousMinSeqRef = useRef<number | null>(null);
  const previousMaxSeqRef = useRef<number | null>(null);
  const previousScrollHeightRef = useRef(0);
  const initializedRef = useRef(false);
  const pendingScrollRef = useRef<"top" | "bottom" | null>(null);

  const totalEntries = entries.length;
  const maxWindow = Math.max(0, totalEntries - maxEntries);
  const visibleStart =
    maxEntries <= 0
      ? 0
      : Math.min(maxWindow, Math.max(0, windowStart ?? maxWindow));
  const visibleEnd = Math.min(totalEntries, visibleStart + Math.max(0, maxEntries));
  const boundedEntries = useMemo(
    () => entries.slice(visibleStart, visibleEnd) as LogEntry[],
    [entries, visibleStart, visibleEnd],
  );
  const hasOlderLoaded = visibleStart > 0;
  const hasNewerLoaded = visibleEnd < totalEntries || visibleStart < maxWindow;
  const hiddenOlderCount = visibleStart;
  const hiddenNewerCount = totalEntries - visibleEnd;

  useLayoutEffect(() => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }

    const currentSeqs = new Set(entries.map((entry) => entry.seq));
    const added = entries.filter(
      (entry) => !previousSeqsRef.current.has(entry.seq),
    );
    const previousMin = previousMinSeqRef.current;
    const previousMax = previousMaxSeqRef.current;

    if (!initializedRef.current) {
      initializedRef.current = true;
      previousSeqsRef.current = currentSeqs;
      previousMinSeqRef.current = entries[0]?.seq ?? null;
      previousMaxSeqRef.current = entries.at(-1)?.seq ?? null;
      previousScrollHeightRef.current = element.scrollHeight;
      if (followTailRef.current) {
        element.scrollTop = bottomScrollTop(element);
      }
      setAtBottom(true);
      setPendingNewLines(0);
      return;
    }

    const addedOlder =
      previousMin === null
        ? []
        : added.filter((entry) => entry.seq < previousMin);
    const addedNewer =
      previousMax === null
        ? added
        : added.filter((entry) => entry.seq > previousMax);

    if (addedOlder.length > 0 && totalEntries > maxEntries) {
      // Jump to the newly loaded older window instead of letting the
      // newest-500 window silently discard it, and stop auto-following the
      // hidden tail while that older window is displayed.
      setWindowStart(
        Math.min(
          Math.max(0, totalEntries - maxEntries),
          Math.max(0, addedOlder.length - maxEntries),
        ),
      );
      followTailRef.current = false;
      setAtBottom(false);
      pendingScrollRef.current = "top";
      setScrollNonce((current) => current + 1);
    } else if (addedOlder.length > 0) {
      const heightDelta = element.scrollHeight - previousScrollHeightRef.current;
      if (heightDelta > 0) {
        element.scrollTop = element.scrollTop + heightDelta;
      }
    }

    if (addedNewer.length > 0) {
      if (followTailRef.current) {
        element.scrollTop = bottomScrollTop(element);
        setPendingNewLines(0);
        setAtBottom(true);
      } else {
        setPendingNewLines((current) => current + addedNewer.length);
        setAtBottom(false);
      }
    }

    previousSeqsRef.current = currentSeqs;
    previousMinSeqRef.current = entries[0]?.seq ?? null;
    previousMaxSeqRef.current = entries.at(-1)?.seq ?? null;
    previousScrollHeightRef.current = element.scrollHeight;
  }, [entries, maxEntries, totalEntries]);

  useLayoutEffect(() => {
    const pending = pendingScrollRef.current;
    const element = scrollRef.current;
    if (pending === null || !element) {
      return;
    }
    pendingScrollRef.current = null;
    element.scrollTop = pending === "top" ? 0 : bottomScrollTop(element);
    previousScrollHeightRef.current = element.scrollHeight;
  }, [visibleStart, scrollNonce]);

  const handleScroll = () => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    const distanceFromBottom =
      element.scrollHeight - element.scrollTop - element.clientHeight;
    const nowAtBottom = distanceFromBottom <= BOTTOM_THRESHOLD;
    previousScrollHeightRef.current = element.scrollHeight;
    followTailRef.current = nowAtBottom;
    setAtBottom(nowAtBottom);
    if (nowAtBottom) {
      setPendingNewLines(0);
    }
  };

  const jumpToLatest = () => {
    const element = scrollRef.current;
    pendingScrollRef.current = null;
    followTailRef.current = true;
    setWindowStart(null);
    setAtBottom(true);
    setPendingNewLines(0);
    if (element) {
      element.scrollTop = bottomScrollTop(element);
      previousScrollHeightRef.current = element.scrollHeight;
    }
  };

  const showOlderLoaded = () => {
    followTailRef.current = false;
    setAtBottom(false);
    setWindowStart(Math.max(0, visibleStart - maxEntries));
  };

  const showNewerLoaded = () => {
    const nextStart = Math.min(maxWindow, visibleStart + maxEntries);
    if (nextStart >= maxWindow) {
      pendingScrollRef.current = null;
      setWindowStart(null);
      followTailRef.current = true;
      setAtBottom(true);
      setPendingNewLines(0);
      const element = scrollRef.current;
      if (element) {
        element.scrollTop = bottomScrollTop(element);
        previousScrollHeightRef.current = element.scrollHeight;
      }
    } else {
      followTailRef.current = false;
      setWindowStart(nextStart);
    }
  };

  const viewingOldWindow = visibleStart < maxWindow;
  const jumpLabel =
    pendingNewLines > 0
      ? `Jump to latest (${pendingNewLines} new ${pendingNewLines === 1 ? "line" : "lines"})`
      : "Jump to latest";

  return (
    <Column fillWidth gap="8">
      <Row fillWidth gap="8" vertical="center" horizontal="between" wrap>
        <Row gap="8" vertical="center" wrap>
          {hasOlder || loadingOlder ? (
            <Button
              variant="secondary"
              size="s"
              label="Load older"
              aria-label="Load older"
              loading={loadingOlder}
              disabled={loadingOlder}
              onClick={() => onLoadOlder?.()}
            />
          ) : null}
          {hasOlderLoaded ? (
            <Button
              variant="secondary"
              size="s"
              label="Older loaded"
              aria-label="Older loaded"
              onClick={showOlderLoaded}
            />
          ) : null}
          {hasNewerLoaded ? (
            <Button
              variant="secondary"
              size="s"
              label="Newer loaded"
              aria-label="Newer loaded"
              onClick={showNewerLoaded}
            />
          ) : null}
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            {totalEntries > boundedEntries.length
              ? `${boundedEntries.length} of ${totalEntries} loaded lines`
              : `${boundedEntries.length} line${boundedEntries.length === 1 ? "" : "s"}`}
            {hiddenOlderCount > 0 || hiddenNewerCount > 0
              ? ` (${hiddenOlderCount} older, ${hiddenNewerCount} newer hidden)`
              : ""}
          </Text>
        </Row>
        {!atBottom || viewingOldWindow ? (
          <Button
            variant="secondary"
            size="s"
            prefixIcon="arrowDown"
            label={jumpLabel}
            onClick={jumpToLatest}
          />
        ) : null}
      </Row>

      {error ? (
        <Column gap="8" fillWidth>
          <Feedback tone="danger" title="Could not load run logs" description={error} />
          {onRetry ? (
            <Row>
              <Button
                type="button"
                variant="secondary"
                size="s"
                label="Retry logs"
                aria-label="Retry logs"
                onClick={onRetry}
              />
            </Row>
          ) : null}
        </Column>
      ) : null}

      <div
        ref={scrollRef}
        id="mc-log-panel"
        role="log"
        aria-label="Run log"
        aria-live="polite"
        onScroll={handleScroll}
        style={scrollStyle}
      >
        {boundedEntries.length === 0 ? (
          <Column gap="4">
            <Text textVariant="body-default-s" onBackground="neutral-weak">
              No log lines yet.
            </Text>
            <Text textVariant="body-default-xs" onBackground="neutral-weak">
              Next: the run log appears here as entries are recorded or when
              older pages load.
            </Text>
          </Column>
        ) : (
          <Column fillWidth gap="4">
            {boundedEntries.map((entry) => (
              <Row key={entry.seq} gap="8" vertical="start" wrap={false}>
                <Text
                  as="span"
                  textVariant="code-default-s"
                  onBackground="neutral-weak"
                  style={{ whiteSpace: "nowrap" }}
                >
                  {entry.at}
                </Text>
                <Tag size="s" label={entry.level.toUpperCase()} tone={levelTone(entry.level)} />
                <Text
                  as="span"
                  textVariant="code-default-s"
                  style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
                >
                  {entry.message}
                </Text>
              </Row>
            ))}
          </Column>
        )}
      </div>
    </Column>
  );
}
