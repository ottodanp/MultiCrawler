"use client";

import { Tab, TabList, Tabs } from "@once-ui-system/core";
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
    <Tabs
      value={value}
      onValueChange={(next) => {
        if (next === "internal" || next === "external" || next === "excluded") {
          onChange(next);
        }
      }}
    >
      <TabList aria-label="Link classification">
        {LINK_CLASSIFICATIONS.map((item) => (
          <Tab key={item.value} value={item.value}>
            {item.label}
          </Tab>
        ))}
      </TabList>
    </Tabs>
  );
}
