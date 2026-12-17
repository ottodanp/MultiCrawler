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
  maxEntries = LOG_RING_CAPACITY,
}: LogPanelProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [pendingNewLines, setPendingNewLines] = useState(0);
  const [atBottom, setAtBottom] = useState(true);
  const followTailRef = useRef(true);
  const previousSeqsRef = useRef<Set<number>>(new Set());
  const previousMinSeqRef = useRef<number | null>(null);
  const previousScrollHeightRef = useRef(0);
  const initializedRef = useRef(false);

  const boundedEntries = useMemo(() => {
    if (entries.length <= maxEntries) {
      return entries as LogEntry[];
    }
    return entries.slice(entries.length - maxEntries);
  }, [entries, maxEntries]);

  useLayoutEffect(() => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }

    const currentSeqs = new Set(boundedEntries.map((entry) => entry.seq));
    const added = boundedEntries.filter(
      (entry) => !previousSeqsRef.current.has(entry.seq),
    );
    const previousMin = previousMinSeqRef.current;

    if (!initializedRef.current) {
      initializedRef.current = true;
      previousSeqsRef.current = currentSeqs;
      previousMinSeqRef.current = boundedEntries[0]?.seq ?? null;
      previousScrollHeightRef.current = element.scrollHeight;
      if (followTailRef.current) {
        element.scrollTop = bottomScrollTop(element);
      }
      setAtBottom(true);
      setPendingNewLines(0);
      return;
    }

    const addedOlder =
      previousMin !== null &&
      added.length > 0 &&
      added.every((entry) => entry.seq < previousMin)
        ? added.length
        : 0;
    const addedNewer = added.length - addedOlder;

    if (addedOlder > 0) {
      const heightDelta = element.scrollHeight - previousScrollHeightRef.current;
      if (heightDelta > 0) {
        element.scrollTop = element.scrollTop + heightDelta;
      }
    }

    if (addedNewer > 0) {
      if (followTailRef.current) {
        element.scrollTop = bottomScrollTop(element);
        setPendingNewLines(0);
        setAtBottom(true);
      } else {
        setPendingNewLines((current) => current + addedNewer);
        setAtBottom(false);
      }
    }

    previousSeqsRef.current = currentSeqs;
    previousMinSeqRef.current = boundedEntries[0]?.seq ?? null;
    previousScrollHeightRef.current = element.scrollHeight;
  }, [boundedEntries, maxEntries]);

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
    followTailRef.current = true;
    setAtBottom(true);
    setPendingNewLines(0);
    if (element) {
      element.scrollTop = bottomScrollTop(element);
      previousScrollHeightRef.current = element.scrollHeight;
    }
  };

  const jumpLabel =
    pendingNewLines > 0
      ? `Jump to latest (${pendingNewLines} new ${pendingNewLines === 1 ? "line" : "lines"})`
      : "Jump to latest";

  return (
    <Column fillWidth gap="8">
      <Row fillWidth gap="8" vertical="center" horizontal="between" wrap>
        <Row gap="8" vertical="center">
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
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            {boundedEntries.length} line{boundedEntries.length === 1 ? "" : "s"}
          </Text>
        </Row>
        {!atBottom ? (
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
        <Feedback tone="danger" title="Could not load run logs" description={error} />
      ) : null}

      <div ref={scrollRef} role="log" aria-label="Run log" onScroll={handleScroll} style={scrollStyle}>
        {boundedEntries.length === 0 ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            No log lines yet.
          </Text>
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
