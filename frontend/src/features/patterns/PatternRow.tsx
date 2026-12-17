"use client";

import {
  Button,
  Column,
  Input,
  Row,
  Switch,
  Text,
  ToggleButton,
} from "@once-ui-system/core";
import type { PatternKind } from "@/lib/ipc/types";

export const REGEX_SYNTAX_HELP =
  "Patterns use Rust regex syntax. Matching is linear-time; look-around and backreferences are not supported.";
export const REGEX_INLINE_CASE_HELP =
  "Regex case sensitivity is written inline, for example (?i) for case-insensitive matching. Regex rows always save case_sensitive false.";

export interface PatternDraft {
  id: string;
  kind: PatternKind;
  pattern: string;
  case_sensitive: boolean;
}

export interface PatternRowProps {
  index: number;
  row: PatternDraft;
  error?: string | null;
  disabled?: boolean;
  onChange: (patch: Partial<Omit<PatternDraft, "id">>) => void;
  onRemove: () => void;
}

export function PatternRow({
  index,
  row,
  error,
  disabled = false,
  onChange,
  onRemove,
}: PatternRowProps) {
  const groupLabel = `Pattern ${index + 1}`;
  const textId = `pattern-text-${row.id}`;
  const caseId = `pattern-case-${row.id}`;

  function changeKind(kind: PatternKind) {
    if (kind === row.kind) {
      return;
    }
    onChange({
      kind,
      // Regex case sensitivity is written inline with (?i); regex rows always
      // send case_sensitive false and hide the case toggle.
      case_sensitive: kind === "literal" ? row.case_sensitive : false,
    });
  }

  return (
    <Column
      role="group"
      aria-label={groupLabel}
      fillWidth
      background="page"
      border
      radius="m"
      padding="12"
      gap="12"
    >
      <Row
        fillWidth
        horizontal="between"
        vertical="center"
        gap="8"
        wrap
      >
        <Text textVariant="label-strong-s">{groupLabel}</Text>
        <Row gap="8" vertical="center" wrap>
          <Row
            id={`mc-pattern-kind-${index}`}
            gap="4"
            role="group"
            aria-label={`${groupLabel} kind`}
          >
            <ToggleButton
              id={`mc-pattern-kind-${index}-literal`}
              label="Literal"
              selected={row.kind === "literal"}
              disabled={disabled}
              onClick={() => changeKind("literal")}
            />
            <ToggleButton
              id={`mc-pattern-kind-${index}-regex`}
              label="Regex"
              selected={row.kind === "regex"}
              disabled={disabled}
              onClick={() => changeKind("regex")}
            />
          </Row>
          <Button
            id={`mc-pattern-remove-${index}`}
            type="button"
            variant="secondary"
            tone="danger"
            size="s"
            label="Remove"
            aria-label={`Remove pattern ${index + 1}`}
            disabled={disabled}
            onClick={onRemove}
          />
        </Row>
      </Row>

      <div id={textId}>
        <Input
          id={`mc-pattern-text-${index}`}
          label="Pattern text"
          value={row.pattern}
          disabled={disabled}
          onChange={(event) => onChange({ pattern: event.target.value })}
          error={Boolean(error)}
          errorMessage={error ?? undefined}
          description={
            row.kind === "regex"
              ? "Rust regex syntax; linear-time, no look-around or backreferences."
              : "Exact literal text to find in scanned pages."
          }
          spellCheck={false}
          autoComplete="off"
        />
      </div>

      {row.kind === "literal" ? (
        <div id={`mc-pattern-case-${index}`}>
          <Switch
            id={caseId}
            checked={row.case_sensitive}
            disabled={disabled}
            onCheckedChange={(checked) => onChange({ case_sensitive: checked })}
            label="Case sensitive"
            description="Off by default: literal patterns match case-insensitively."
          />
        </div>
      ) : (
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          {REGEX_INLINE_CASE_HELP}
        </Text>
      )}
    </Column>
  );
}
