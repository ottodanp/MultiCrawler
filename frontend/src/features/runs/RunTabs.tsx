"use client";

import { Tab, TabList } from "@once-ui-system/core";
import { RUN_TABS } from "@/lib/routing/hash-route";

const TAB_LABELS: Partial<Record<(typeof RUN_TABS)[number], string>> = {
  chart: "Chart",
};

export function RunTabs() {
  return (
    <TabList aria-label="Run sections">
      {RUN_TABS.map((tab) => (
        <Tab key={tab} id={`mc-run-tab-${tab}`} value={tab}>
          {TAB_LABELS[tab] ?? tab}
        </Tab>
      ))}
    </TabList>
  );
}
