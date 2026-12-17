"use client";

import {
  Button,
  Column,
  Dialog,
  Feedback,
  Row,
  Tag,
  Text,
} from "@once-ui-system/core";
import { useEffect, useRef, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { PatternSet } from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { PatternSetEditor } from "./PatternSetEditor";

interface DeletePatternSetDialogProps {
  patternSet: PatternSet;
  open: boolean;
  onClose: () => void;
  onDeleted?: () => void;
}

function DeletePatternSetDialog({
  patternSet,
  open,
  onClose,
  onDeleted,
}: DeletePatternSetDialogProps) {
  const api = useMultiCrawlerApi();
  const { dispatch } = useAppStore();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  function handleClose() {
    if (pending) {
      return;
    }
    setError(null);
    onClose();
  }

  async function handleConfirm() {
    if (pending) {
      return;
    }
    setPending(true);
    setError(null);
    try {
      await api.deletePatternSet(patternSet.pattern_set_id);
      dispatch({
        type: "pattern_set_deleted",
        patternSetId: patternSet.pattern_set_id,
      });
      onDeleted?.();
      onClose();
    } catch (caught: unknown) {
      setError(describeError(caught));
    } finally {
      setPending(false);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={handleClose}
      closeOnClickaway={!pending}
      showClose={!pending}
      title="Delete pattern set"
      description={`Delete "${patternSet.name}"? Saved sites that reference this set must remove it first; existing runs keep their snapshot.`}
      footer={
        <Row gap="8" horizontal="end" fillWidth>
          <Button
            variant="secondary"
            label="Cancel"
            disabled={pending}
            onClick={handleClose}
          />
          <Button
            variant="primary"
            tone="danger"
            label="Delete pattern set"
            aria-label="Delete pattern set"
            loading={pending}
            disabled={pending}
            onClick={() => {
              void handleConfirm();
            }}
          />
        </Row>
      }
    >
      <Column gap="12" fillWidth>
        <Text textVariant="body-default-s">
          Pattern set: {patternSet.name}
        </Text>
        {error ? (
          <Feedback
            tone="danger"
            title="Could not delete pattern set"
            description={error}
          />
        ) : null}
      </Column>
    </Dialog>
  );
}

type EditorMode = { kind: "new" } | { kind: "edit"; patternSet: PatternSet } | null;

export function PatternSetList() {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [editorMode, setEditorMode] = useState<EditorMode>(null);
  const [deleteTarget, setDeleteTarget] = useState<PatternSet | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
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
        if (cancelled) {
          return;
        }
        if (generation !== listGenerationRef.current) {
          setLoading(false);
          return;
        }
        if (revisionRef.current !== baseRevision) {
          setLoading(false);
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
        if (cancelled) {
          return;
        }
        if (generation !== listGenerationRef.current) {
          setLoading(false);
          return;
        }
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

  function handleSaved(saved: PatternSet) {
    listGenerationRef.current += 1;
    setLoading(false);
    setLoadError(null);
    dispatch({ type: "pattern_set_saved", patternSet: saved });
    setEditorMode(null);
    setStatusMessage(`Pattern set "${saved.name}" saved.`);
  }

  function handleDeleted() {
    listGenerationRef.current += 1;
    setLoading(false);
    setLoadError(null);
  }

  function retry() {
    setLoading(true);
    setLoadError(null);
    setReloadToken((current) => current + 1);
  }

  return (
    <ViewShell
      title="Pattern Sets"
      description="Reusable named sets of literal and Rust-regex patterns for scanning page content."
    >
      {editorMode ? (
        <PatternSetEditor
          key={
            editorMode.kind === "edit"
              ? editorMode.patternSet.pattern_set_id
              : "new"
          }
          initialSet={editorMode.kind === "edit" ? editorMode.patternSet : null}
          onCancel={() => setEditorMode(null)}
          onSaved={handleSaved}
        />
      ) : (
        <>
          <Row
            fillWidth
            horizontal="between"
            vertical="center"
            gap="12"
            wrap
          >
            <Text textVariant="body-default-s" onBackground="neutral-weak">
              {state.patternSets.length} saved pattern{" "}
              {state.patternSets.length === 1 ? "set" : "sets"}
            </Text>
            <Button
              variant="primary"
              prefixIcon="plus"
              label="New pattern set"
              onClick={() => {
                setStatusMessage(null);
                setEditorMode({ kind: "new" });
              }}
            />
          </Row>

          {statusMessage ? (
            <Text
              role="status"
              textVariant="body-default-s"
              onBackground="success-medium"
            >
              {statusMessage}
            </Text>
          ) : null}

          {loading && state.patternSets.length === 0 ? (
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
                <Button variant="secondary" label="Retry" onClick={retry} />
              </Row>
            </Column>
          ) : null}

          {!loading && !loadError && state.patternSets.length === 0 ? (
            <Column gap="8" fillWidth>
              <Text textVariant="body-default-m">
                No pattern sets saved yet.
              </Text>
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                Create a named set of literal and regex patterns, then select it
                on a site to scan page content for matches.
              </Text>
            </Column>
          ) : null}

          {state.patternSets.length > 0 ? (
            <Column fillWidth border radius="l" paddingX="16" paddingY="4">
              {state.patternSets.map((set, index) => (
                <Column
                  key={set.pattern_set_id}
                  role="group"
                  aria-label={set.name}
                  fillWidth
                  gap="8"
                  paddingY="12"
                  borderTop={index > 0}
                >
                  <Row
                    fillWidth
                    gap="12"
                    vertical="center"
                    horizontal="between"
                    wrap
                  >
                    <Column gap="4" flex={1} minWidth="12rem">
                      <Row gap="8" vertical="center" wrap>
                        <Text textVariant="body-strong-m">{set.name}</Text>
                        <Tag
                          size="s"
                          label={`${set.patterns.length} pattern${set.patterns.length === 1 ? "" : "s"}`}
                        />
                      </Row>
                      <Column gap="2">
                        {set.patterns.map((pattern, patternIndex) => (
                          <Text
                            key={`${pattern.kind}-${patternIndex}`}
                            textVariant="body-default-xs"
                            onBackground="neutral-weak"
                            style={{ overflowWrap: "anywhere" }}
                          >
                            {pattern.kind}
                            {pattern.kind === "literal" && pattern.case_sensitive
                              ? " (case-sensitive)"
                              : ""}
                            : {pattern.pattern}
                          </Text>
                        ))}
                      </Column>
                    </Column>
                    <Row gap="8" vertical="center">
                      <Button
                        variant="secondary"
                        size="s"
                        label="Edit"
                        onClick={() => {
                          setStatusMessage(null);
                          setEditorMode({ kind: "edit", patternSet: set });
                        }}
                      />
                      <Button
                        variant="secondary"
                        tone="danger"
                        size="s"
                        label="Delete"
                        onClick={() => setDeleteTarget(set)}
                      />
                    </Row>
                  </Row>
                </Column>
              ))}
            </Column>
          ) : null}
        </>
      )}

      {deleteTarget ? (
        <DeletePatternSetDialog
          key={deleteTarget.pattern_set_id}
          patternSet={deleteTarget}
          open
          onClose={() => setDeleteTarget(null)}
          onDeleted={handleDeleted}
        />
      ) : null}
    </ViewShell>
  );
}
