"use client";

import { Tab, TabList } from "@once-ui-system/core";
import { RUN_TABS } from "@/lib/routing/hash-route";

export function RunTabs() {
  return (
    <TabList aria-label="Run sections">
      {RUN_TABS.map((tab) => (
        <Tab key={tab} value={tab}>
          {tab}
        </Tab>
      ))}
    </TabList>
  );
}
