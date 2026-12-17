"use client";

import {
  Column,
  Heading,
  Row,
  Text,
  ToggleButton,
} from "@once-ui-system/core";
import { useAppStore } from "@/lib/store/app-store";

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
  const { state } = useAppStore();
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

  const selectedNames = patternSets
    .filter((set) => selectedIds.includes(set.pattern_set_id))
    .map((set) => set.name);

  return (
    <Column fillWidth gap="12">
      <Heading as="h2" textVariant="display-strong-xs">
        Pattern sets
      </Heading>
      <Text textVariant="body-default-s" onBackground="neutral-weak">
        {PATTERN_SET_SELECTOR_HELP}
      </Text>

      {patternSets.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          No pattern sets saved yet. Create one in Pattern Sets to select it
          here.
        </Text>
      ) : (
        <Row gap="8" wrap role="group" aria-label="Pattern sets">
          {patternSets.map((set) => {
            const selected = selectedIds.includes(set.pattern_set_id);
            return (
              <ToggleButton
                key={set.pattern_set_id}
                label={set.name}
                selected={selected}
                disabled={disabled}
                onClick={() => toggle(set.pattern_set_id)}
              />
            );
          })}
        </Row>
      )}

      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        {selectedNames.length > 0
          ? `Selected pattern sets: ${selectedNames.join(", ")}`
          : "No pattern sets selected; this site will not scan pages for flag matches."}
      </Text>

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
