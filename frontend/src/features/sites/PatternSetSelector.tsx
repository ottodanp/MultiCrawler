"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Row,
  Text,
  ToggleButton,
} from "@once-ui-system/core";
import { useEffect, useRef, useState } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import { describeError, useAppStore } from "@/lib/store/app-store";

export const PATTERN_SET_SELECTOR_HELP =
  "Choose saved pattern sets to scan page content for matches. Edits to a pattern set affect future runs only; existing runs keep the pattern set snapshot taken at run start.";

export interface PatternSetSelectorProps {
  selectedIds: readonly string[];
  disabled?: boolean;
  error?: string;
  onChange: (ids: string[]) => void;
}

export function PatternSetSelector({
  selectedIds,
  disabled = false,
  error,
  onChange,
}: PatternSetSelectorProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const listGenerationRef = useRef(0);
  const revisionRef = useRef(state.patternSetsRevision);

  useEffect(() => {
    revisionRef.current = state.patternSetsRevision;
  }, [state.patternSetsRevision]);

  useEffect(() => {
    let cancelled = false;
    const generation = ++listGenerationRef.current;
    const baseRevision = revisionRef.current;
    (async () => {
      try {
        const sets = await api.listPatternSets();
        if (cancelled || generation !== listGenerationRef.current) {
          return;
        }
        dispatch({
          type: "pattern_sets_loaded",
          patternSets: sets,
          baseRevision,
        });
        setLoadError(null);
        setLoading(false);
      } catch (caught: unknown) {
        if (cancelled || generation !== listGenerationRef.current) {
          return;
        }
        // If a local save/delete happened while this request was in flight,
        // its result is newer; do not surface a stale failure.
        if (revisionRef.current !== baseRevision) {
          setLoading(false);
          return;
        }
        setLoadError(describeError(caught));
        setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [api, dispatch, reloadToken]);

  function retry() {
    setLoadError(null);
    setLoading(true);
    setReloadToken((current) => current + 1);
  }

  const patternSets = state.patternSets;

  function toggle(patternSetId: string) {
    if (disabled) {
      return;
    }
    if (selectedIds.includes(patternSetId)) {
      onChange(selectedIds.filter((id) => id !== patternSetId));
    } else {
      onChange([...selectedIds, patternSetId]);
    }
  }

  const canResolveSelection = !loading && !loadError;
  const selectedNames = patternSets
    .filter((set) => selectedIds.includes(set.pattern_set_id))
    .map((set) => set.name);
  const unresolvedIds = canResolveSelection
    ? selectedIds.filter(
        (id) => !patternSets.some((set) => set.pattern_set_id === id),
      )
    : [];
  const selectedSummary =
    selectedIds.length === 0
      ? "No pattern sets selected; this site will not scan pages for flag matches."
      : canResolveSelection
        ? `Selected pattern sets: ${[...selectedNames, ...unresolvedIds].join(", ")}`
        : `Selected pattern set IDs: ${selectedIds.join(", ")}`;

  return (
    <Column fillWidth gap="12">
      <Heading as="h2" textVariant="display-strong-xs">
        Pattern sets
      </Heading>
      <Text textVariant="body-default-s" onBackground="neutral-weak">
        {PATTERN_SET_SELECTOR_HELP}
      </Text>

      {loading && patternSets.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading pattern sets…
        </Text>
      ) : null}

      {loadError ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load pattern sets"
            description={loadError}
          />
          <Row>
            <Button
              variant="secondary"
              label="Retry pattern sets"
              aria-label="Retry pattern sets"
              onClick={retry}
            />
          </Row>
        </Column>
      ) : null}

      {!loading && !loadError && patternSets.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          No pattern sets saved yet. Create one in Pattern Sets to select it
          here.
        </Text>
      ) : null}

      {patternSets.length > 0 ? (
        <Row gap="8" wrap role="group" aria-label="Pattern sets">
          {patternSets.map((set) => {
            const selected = selectedIds.includes(set.pattern_set_id);
            return (
              <ToggleButton
                key={set.pattern_set_id}
                id={`mc-pattern-select-${set.pattern_set_id}`}
                label={set.name}
                selected={selected}
                disabled={disabled}
                onClick={() => toggle(set.pattern_set_id)}
              />
            );
          })}
        </Row>
      ) : null}

      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        {selectedSummary}
      </Text>

      {canResolveSelection && unresolvedIds.length > 0 ? (
        <Text
          role="status"
          textVariant="body-default-xs"
          onBackground="warning-medium"
        >
          Pattern set IDs not found in the saved library:{" "}
          {unresolvedIds.join(", ")}
        </Text>
      ) : null}

      {error ? (
        <Text
          role="alert"
          textVariant="body-default-s"
          onBackground="danger-medium"
        >
          {error}
        </Text>
      ) : null}
    </Column>
  );
}
