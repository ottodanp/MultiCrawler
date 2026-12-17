"use client";

import { Column, Feedback, Row, Text } from "@once-ui-system/core";
import type { ScanCoverage } from "@/lib/ipc/types";

export interface ScanCoverageBannerProps {
  coverage: ScanCoverage | null;
}

export function ScanCoverageBanner({ coverage }: ScanCoverageBannerProps) {
  if (!coverage) {
    return null;
  }

  const partial = coverage.pages_partial > 0;
  const failed = coverage.scan_failed > 0;
  const truncated = coverage.matches_truncated > 0;
  const warningParts: string[] = [];
  if (partial) {
    warningParts.push(
      `${coverage.pages_partial} page(s) were too large and scanned on a prefix only; matches in the unscanned remainder may be missing.`,
    );
  }
  if (failed) {
    warningParts.push(
      `${coverage.scan_failed} page scan(s) failed, so those pages were not fully checked.`,
    );
  }
  if (truncated) {
    warningParts.push(
      `${coverage.matches_truncated} page(s) reached the match cap and may have more matches than listed.`,
    );
  }

  return (
    <Column
      fillWidth
      gap="8"
      role="region"
      aria-label="Scan coverage"
    >
      <Column
        fillWidth
        background="page"
        border
        radius="m"
        padding="12"
        gap="8"
      >
        <Text textVariant="label-strong-s">Scan coverage</Text>
        <Row gap="16" wrap fillWidth>
          <Text textVariant="body-default-s">
            Pages scanned: {coverage.pages_scanned}
          </Text>
          <Text textVariant="body-default-s">
            Pages partial: {coverage.pages_partial}
          </Text>
          <Text textVariant="body-default-s">
            Non-text skipped: {coverage.non_text_skipped}
          </Text>
          <Text textVariant="body-default-s">
            Scan failed: {coverage.scan_failed}
          </Text>
          <Text textVariant="body-default-s">
            Matches truncated: {coverage.matches_truncated}
          </Text>
        </Row>
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          Counts cover successful in-scope textual page responses (HTML, XHTML,
          XML, JSON, plain text). Downloaded assets and binary responses are not
          scanned, and matches from excluded hosts are withheld.
        </Text>
      </Column>
      {partial || failed || truncated ? (
        <Feedback
          tone="warning"
          title="Scan coverage is partial"
          description={warningParts.join(" ")}
        />
      ) : null}
    </Column>
  );
}
