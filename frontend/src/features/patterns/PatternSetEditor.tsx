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
import { useState } from "react";
import { isCmdError } from "@/lib/ipc/api";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type {
  PatternKind,
  PatternSet,
  PatternSetInput,
} from "@/lib/ipc/types";
import { describeError } from "@/lib/store/app-store";
import {
  PatternRow,
  REGEX_SYNTAX_HELP,
  type PatternDraft,
} from "./PatternRow";

export { REGEX_INLINE_CASE_HELP, REGEX_SYNTAX_HELP } from "./PatternRow";

export const DUPLICATE_ROW_ERROR = "Duplicate pattern row.";

export interface PatternSetValidationErrors {
  name?: string;
  patterns?: string;
  rows: Record<string, string>;
}

function rowKey(kind: PatternKind, pattern: string, caseSensitive: boolean): string {
  return kind === "regex"
    ? `regex\u0000${pattern}`
    : `literal\u0000${pattern}\u0000${caseSensitive ? "1" : "0"}`;
}

export function validatePatternSetDraft(
  name: string,
  rows: readonly PatternDraft[],
): { ok: boolean; errors: PatternSetValidationErrors } {
  const errors: PatternSetValidationErrors = { rows: {} };

  if (!name.trim()) {
    errors.name = "Set name is required.";
  }

  if (rows.length === 0) {
    errors.patterns = "Add at least one pattern.";
    return { ok: false, errors };
  }

  const seen = new Set<string>();
  for (const row of rows) {
    if (!row.pattern.trim()) {
      errors.rows[row.id] = "Pattern text is required.";
      continue;
    }
    const effectiveCaseSensitive =
      row.kind === "literal" ? row.case_sensitive : false;
    const key = rowKey(row.kind, row.pattern, effectiveCaseSensitive);
    if (seen.has(key)) {
      errors.rows[row.id] = DUPLICATE_ROW_ERROR;
    } else {
      seen.add(key);
    }
  }

  return {
    ok:
      !errors.name &&
      !errors.patterns &&
      Object.keys(errors.rows).length === 0,
    errors,
  };
}

export interface PatternSetBackendErrorMapping {
  name?: string;
  patterns?: string;
  rows: Record<string, string>;
  formError: string | null;
}

function parseRowIndexField(field: string): number | null {
  const match = /^patterns?[.[/:](\d+)(?:\])?(?:\..*)?$/i.exec(field.trim());
  if (!match) {
    return null;
  }
  const parsed = Number.parseInt(match[1], 10);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : null;
}

/**
 * Maps a CmdError from save_pattern_set onto the form. Backends may identify
 * the offending row via a field path such as patterns[1], or report the
 * generic field "patterns"; in the latter case the row is inferred from the
 * pattern text or "Pattern N" mention in the message, then from the sole
 * regex row when unambiguous.
 */
export function mapPatternSetBackendError(
  error: unknown,
  rows: readonly PatternDraft[],
): PatternSetBackendErrorMapping {
  const message = describeError(error);
  if (!isCmdError(error)) {
    return { rows: {}, formError: message };
  }
  const field = error.field ?? "";

  if (field === "name") {
    return { rows: {}, name: message, formError: null };
  }

  if (field === "patterns" || field === "pattern" || field.startsWith("patterns")) {
    const explicitIndex = parseRowIndexField(field);
    if (explicitIndex !== null && explicitIndex < rows.length) {
      return {
        rows: { [rows[explicitIndex].id]: message },
        formError: null,
      };
    }

    const matchingPatternRows = rows.filter(
      (row) => row.pattern.length > 0 && message.includes(row.pattern),
    );
    if (matchingPatternRows.length === 1) {
      return {
        rows: { [matchingPatternRows[0].id]: message },
        formError: null,
      };
    }

    const messageIndex = /pattern\s+(?:row\s+)?(\d+)/i.exec(message);
    if (messageIndex) {
      const index = Number.parseInt(messageIndex[1], 10) - 1;
      if (index >= 0 && index < rows.length) {
        return { rows: { [rows[index].id]: message }, formError: null };
      }
    }

    const regexRows = rows.filter(
      (row) => row.kind === "regex" && row.pattern.length > 0,
    );
    if (regexRows.length === 1) {
      return { rows: { [regexRows[0].id]: message }, formError: null };
    }

    return { rows: {}, patterns: message, formError: null };
  }

  return { rows: {}, formError: message };
}

let patternRowCounter = 0;

function createPatternRow(
  kind: PatternKind = "literal",
  pattern = "",
  caseSensitive = false,
): PatternDraft {
  patternRowCounter += 1;
  return {
    id: `pattern-row-${patternRowCounter}`,
    kind,
    pattern,
    case_sensitive: kind === "literal" ? caseSensitive : false,
  };
}

export interface PatternSetEditorProps {
  initialSet: PatternSet | null;
  onCancel: () => void;
  onSaved: (set: PatternSet) => void;
}

export function PatternSetEditor({
  initialSet,
  onCancel,
  onSaved,
}: PatternSetEditorProps) {
  const api = useMultiCrawlerApi();
  const [name, setName] = useState(initialSet?.name ?? "");
  const [rows, setRows] = useState<PatternDraft[]>(() =>
    initialSet && initialSet.patterns.length > 0
      ? initialSet.patterns.map((pattern) =>
          createPatternRow(
            pattern.kind,
            pattern.pattern,
            pattern.case_sensitive,
          ),
        )
      : [createPatternRow()],
  );
  const [errors, setErrors] = useState<PatternSetValidationErrors>({
    rows: {},
  });
  const [formError, setFormError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  function clearNameError() {
    setErrors((current) => {
      if (!current.name) {
        return current;
      }
      const next = { ...current };
      delete next.name;
      return next;
    });
    setFormError(null);
  }

  function clearRowError(rowId: string) {
    setErrors((current) => {
      let changed = false;
      const nextRows = { ...current.rows };
      if (rowId in nextRows) {
        delete nextRows[rowId];
        changed = true;
      }
      // Editing, changing the kind of, adding, or removing a row changes
      // duplicate relationships for every row, so sibling duplicate errors
      // are stale and must clear too.
      for (const [id, message] of Object.entries(nextRows)) {
        if (message === DUPLICATE_ROW_ERROR) {
          delete nextRows[id];
          changed = true;
        }
      }
      if (current.patterns) {
        changed = true;
      }
      if (!changed) {
        return current;
      }
      const next = { ...current, rows: nextRows };
      if (current.patterns) {
        delete next.patterns;
      }
      return next;
    });
    setFormError(null);
  }

  function updateName(value: string) {
    setName(value);
    clearNameError();
  }

  function updateRow(rowId: string, patch: Partial<Omit<PatternDraft, "id">>) {
    setRows((current) =>
      current.map((row) =>
        row.id === rowId
          ? {
              ...row,
              ...patch,
              case_sensitive:
                (patch.kind ?? row.kind) === "regex"
                  ? false
                  : (patch.case_sensitive ?? row.case_sensitive),
            }
          : row,
      ),
    );
    clearRowError(rowId);
  }

  function addPattern() {
    setRows((current) => [...current, createPatternRow()]);
    setErrors((current) => {
      if (!current.patterns) {
        return current;
      }
      const next = { ...current };
      delete next.patterns;
      return next;
    });
  }

  function removePattern(rowId: string) {
    setRows((current) => current.filter((row) => row.id !== rowId));
    clearRowError(rowId);
  }

  async function handleSave() {
    if (saving) {
      return;
    }
    const validation = validatePatternSetDraft(name, rows);
    if (!validation.ok) {
      setErrors(validation.errors);
      setFormError(null);
      return;
    }
    setErrors({ rows: {} });
    setFormError(null);
    setSaving(true);
    const input: PatternSetInput = {
      pattern_set_id: initialSet?.pattern_set_id ?? null,
      name: name.trim(),
      patterns: rows.map((row) => ({
        kind: row.kind,
        pattern: row.pattern,
        case_sensitive: row.kind === "literal" ? row.case_sensitive : false,
      })),
    };
    try {
      const saved = await api.savePatternSet(input);
      onSaved(saved);
    } catch (caught: unknown) {
      const mapped = mapPatternSetBackendError(caught, rows);
      setErrors({
        ...(mapped.name ? { name: mapped.name } : {}),
        ...(mapped.patterns ? { patterns: mapped.patterns } : {}),
        rows: mapped.rows,
      });
      setFormError(mapped.formError);
    } finally {
      setSaving(false);
    }
  }

  return (
    <Column fillWidth gap="16">
      <Heading as="h2" textVariant="display-strong-xs">
        {initialSet ? "Edit pattern set" : "New pattern set"}
      </Heading>

      <div id="pattern-set-name">
        <Input
          id="mc-pattern-name"
          label="Set name"
          value={name}
          disabled={saving}
          onChange={(event) => updateName(event.target.value)}
          error={Boolean(errors.name)}
          errorMessage={errors.name}
        />
      </div>

      <Column fillWidth gap="8">
        <Text textVariant="label-strong-s">Patterns</Text>
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          {REGEX_SYNTAX_HELP} Invalid regex syntax is rejected when saved.
          Patterns are never executed in this app; matching happens in the crawl
          engine.
        </Text>
        {errors.patterns ? (
          <Text role="alert" textVariant="body-default-s" onBackground="danger-medium">
            {errors.patterns}
          </Text>
        ) : null}

        {rows.map((row, index) => (
          <PatternRow
            key={row.id}
            index={index}
            row={row}
            error={errors.rows[row.id]}
            disabled={saving}
            onChange={(patch) => updateRow(row.id, patch)}
            onRemove={() => removePattern(row.id)}
          />
        ))}

        <Row gap="8" wrap>
          <Button
            id="mc-pattern-add"
            type="button"
            variant="secondary"
            prefixIcon="plus"
            label="Add pattern"
            disabled={saving}
            onClick={addPattern}
          />
        </Row>
      </Column>

      {formError ? (
        <Feedback
          tone="danger"
          title="Could not save pattern set"
          description={formError}
        />
      ) : null}

      <Row gap="8" wrap vertical="center">
        <Button
          id="mc-pattern-save"
          type="button"
          variant="primary"
          label="Save pattern set"
          aria-label="Save pattern set"
          loading={saving}
          disabled={saving}
          onClick={() => {
            void handleSave();
          }}
        />
        <Button
          id="mc-pattern-cancel"
          type="button"
          variant="secondary"
          label="Cancel"
          disabled={saving}
          onClick={onCancel}
        />
      </Row>
    </Column>
  );
}
