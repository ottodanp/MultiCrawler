"use client";

import { Row, ToggleButton } from "@once-ui-system/core";
import type { LinkClassification } from "@/lib/ipc/types";

export const LINK_CLASSIFICATIONS: ReadonlyArray<{
  value: LinkClassification;
  label: string;
}> = [
  { value: "internal", label: "Internal" },
  { value: "external", label: "External" },
  { value: "excluded", label: "Excluded" },
];

export interface LinkClassificationTabsProps {
  value: LinkClassification;
  onChange: (value: LinkClassification) => void;
}

export function LinkClassificationTabs({
  value,
  onChange,
}: LinkClassificationTabsProps) {
  return (
    <Row gap="4" wrap role="group" aria-label="Link classification">
      {LINK_CLASSIFICATIONS.map((item) => (
        <ToggleButton
          key={item.value}
          label={item.label}
          selected={value === item.value}
          onClick={() => onChange(item.value)}
        />
      ))}
    </Row>
  );
}
