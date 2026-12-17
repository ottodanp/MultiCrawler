"use client";

import { Button, Heading, Column, Text } from "@once-ui-system/core";
import type { ReactNode } from "react";
import type { LinkClassification, ScanCoverage } from "@/lib/ipc/types";

export interface EmptyStateProps {
  title: string;
  description: string;
  nextAction?: string;
  children?: ReactNode;
}

/**
 * Shared plain-text empty state used across views. The heading is a real h3
 * landmark for screen readers and the next-action copy points at a concrete
 * recovery step instead of leaving a blank panel.
 */
export function EmptyState({
  title,
  description,
  nextAction,
  children,
}: EmptyStateProps) {
  return (
    <Column
      fillWidth
      background="page"
      border
      radius="l"
      padding="20"
      gap="8"
      data-empty-state=""
    >
      <Heading as="h3" textVariant="display-strong-xs">
        {title}
      </Heading>
      <Text textVariant="body-default-s" onBackground="neutral-weak">
        {description}
      </Text>
      {nextAction ? (
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          {nextAction}
        </Text>
      ) : null}
      {children}
    </Column>
  );
}

export function NoSitesEmptyState() {
  return (
    <EmptyState
      title="No saved sites yet."
      description="Save a site to configure its crawl limits and start a run."
      nextAction="Next: choose New site above, enter a root URL and crawl limits, then Save."
    />
  );
}

export function NoPatternSetsEmptyState() {
  return (
    <EmptyState
      title="No pattern sets saved yet."
      description="Create a named set of literal and regex patterns, then select it on a site to scan page content for matches."
      nextAction="Next: choose New pattern set above, add literal or regex rows, then Save pattern set and select it on a site."
    />
  );
}

export function NoRunsEmptyState({ hasFilters = false }: { hasFilters?: boolean }) {
  return (
    <EmptyState
      title={hasFilters ? "No runs match these filters." : "No run history yet."}
      description={
        hasFilters
          ? "No saved run history matches the current state or host filter."
          : "No runs have been recorded yet. Start a run or batch from the Dashboard."
      }
      nextAction="Next: clear or change the filters above, or start a run from the Dashboard."
    />
  );
}

export function findingsEmptyStateCopy(
  coverage: ScanCoverage,
  hasFilters: boolean,
): { title: string; description: string; nextAction: string } {
  const coverageLimited =
    coverage.pages_scanned === 0 ||
    coverage.pages_partial > 0 ||
    coverage.scan_failed > 0;
  if (coverage.pages_scanned === 0) {
    return {
      title: "Nothing scanned yet",
      description:
        "No pages have been scanned for matches yet. Only successful in-scope textual page responses (HTML, XHTML, XML, JSON, and plain text) are scanned; downloaded assets and binary responses are skipped.",
      nextAction:
        "Next: wait for pages to be scanned or check the run log for skipped or failed pages, then load more findings.",
    };
  }
  if (hasFilters) {
    return {
      title: "No matching findings",
      description: coverageLimited
        ? "No findings match the current pattern-set filter or search. Scan coverage is also partial or incomplete, so matches may be missing."
        : "No findings match the current pattern-set filter or search. All scanned pages were checked for the active filter.",
      nextAction:
        "Next: clear the search or choose All pattern sets to widen the results.",
    };
  }
  if (coverageLimited) {
    return {
      title: "No matches found in partial coverage",
      description: `Coverage is partial or incomplete (${coverage.pages_partial} partial page scan(s), ${coverage.scan_failed} failed scan(s)), so matches may be missing. No matches were found in the pages that were checked.`,
      nextAction:
        "Next: review the partial/failed scan counts above or check the run log before treating this as a complete result.",
    };
  }
  return {
    title: "No matches found",
    description:
      "All scanned pages were checked and none matched the saved pattern sets.",
    nextAction:
      "Next: add or adjust pattern sets on the site and start a new run. Existing runs keep their snapshot.",
  };
}

export function NoMatchesEmptyState({
  coverage,
  hasFilters = false,
}: {
  coverage: ScanCoverage;
  hasFilters?: boolean;
}) {
  const copy = findingsEmptyStateCopy(coverage, hasFilters);
  return (
    <EmptyState
      title={copy.title}
      description={copy.description}
      nextAction={copy.nextAction}
    />
  );
}

function capitalize(value: string): string {
  return value.charAt(0).toUpperCase() + value.slice(1);
}

export function linksEmptyStateCopy(
  classification: LinkClassification,
  hasSearch: boolean,
  isTerminal: boolean,
): string {
  if (hasSearch) {
    return `No ${classification} links match the current search.`;
  }
  if (classification === "excluded") {
    return "No excluded links recorded. Excluding a subdomain moves link edges from or to that host into links/excluded.csv; committed raw and mirror files stay on disk and are labeled excluded.";
  }
  if (isTerminal) {
    return `This run finished without recorded ${classification} links. URL include/exclude patterns or robots.txt rules may have skipped pages, so zero links does not always mean zero pages were reachable.`;
  }
  return `No ${classification} links recorded yet.`;
}

export function NoLinksEmptyState({
  classification,
  hasSearch,
  isTerminal,
}: {
  classification: LinkClassification;
  hasSearch: boolean;
  isTerminal: boolean;
}) {
  return (
    <EmptyState
      title={`No ${capitalize(classification)} links`}
      description={linksEmptyStateCopy(classification, hasSearch, isTerminal)}
      nextAction="Next: change the classification or search, or check the run log for skipped pages and filters."
    />
  );
}

export function NoActiveRunsEmptyState() {
  return (
    <EmptyState
      title="No active runs"
      description="Queued, running, awaiting verification, paused, and interrupted runs from every batch appear here with live progress and run controls."
      nextAction="Next: start a run or batch from the Dashboard or a site page, or open History for completed, failed, and cancelled runs."
    />
  );
}

export function NoChartLinksEmptyState({ isTerminal }: { isTerminal: boolean }) {
  return (
    <EmptyState
      title="No links to chart yet"
      description={
        isTerminal
          ? "This run finished without recorded links, so there are no page connections to draw. URL include/exclude patterns, robots.txt rules, or a single-page crawl can leave the chart empty."
          : "The chart draws crawled pages as nodes and recorded links as directed edges. No links have been recorded for this run yet; pages appear here as the crawl discovers links."
      }
      nextAction="Next: wait for the run to record links, or check the Links tab and run log for skipped pages and filters."
    />
  );
}

export function NoSubdomainsEmptyState() {
  return (
    <EmptyState
      title="No subdomains discovered yet"
      description="Subdomains appear here as in-scope hosts are discovered. Excluding a non-root subdomain stops its work and moves its link edges to links/excluded.csv."
      nextAction="Next: check the run log or wait for in-scope hosts to be discovered; the root host is recorded automatically."
    />
  );
}

export function MissingFolderEmptyState({
  locationLabel,
  onBack,
}: {
  locationLabel: string;
  onBack?: () => void;
}) {
  return (
    <EmptyState
      title="Folder missing"
      description={`The ${locationLabel} folder is missing from this run directory. It is created only when the run writes output there.`}
      nextAction="Next: return to the run folder or check the run log to see whether this output was written."
    >
      {onBack ? (
        <div>
          <Button
            type="button"
            variant="secondary"
            size="s"
            label="Back to run folder"
            aria-label="Back to run folder"
            onClick={onBack}
          />
        </div>
      ) : null}
    </EmptyState>
  );
}

export function NoFilesEmptyState({ locationLabel }: { locationLabel: string }) {
  return (
    <EmptyState
      title="This folder is empty"
      description={`No files or subfolders have been written to ${locationLabel} yet.`}
      nextAction="Next: wait for the run to write output or choose another folder above."
    />
  );
}

export function NoVerificationPendingEmptyState() {
  return (
    <EmptyState
      title="No runs are waiting for verification."
      description="Challenged runs appear here when browser fallback is enabled and a challenge or login pauses the run."
      nextAction="Next: the queue stays empty until a run enters awaiting_verification; then open the browser and verify explicitly."
    />
  );
}
