"use client";

import { Text } from "@once-ui-system/core";
import type { CSSProperties } from "react";
import type { MatchRow } from "@/lib/ipc/types";

export const findingCellStyle: CSSProperties = {
  padding: "var(--static-space-8)",
  borderTop: "1px solid var(--neutral-border-alpha-medium)",
  verticalAlign: "top",
};

const wrapStyle: CSSProperties = {
  overflowWrap: "anywhere",
  wordBreak: "break-word",
};

export interface FindingRowProps {
  row: MatchRow;
}

export function FindingRow({ row }: FindingRowProps) {
  return (
    <tr>
      <td style={findingCellStyle}>
        <Text as="span" textVariant="body-default-s" style={wrapStyle}>
          {row.pattern_set}
        </Text>
      </td>
      <td style={findingCellStyle}>
        <Text as="span" textVariant="code-default-s" style={wrapStyle}>
          {row.pattern}
        </Text>
      </td>
      <td style={findingCellStyle}>
        <Text as="span" textVariant="code-default-s">
          {row.kind}
        </Text>
      </td>
      <td style={findingCellStyle}>
        <span title={row.url} style={wrapStyle}>
          {row.url}
        </span>
      </td>
      <td style={findingCellStyle}>
        <Text as="span" textVariant="body-default-s">
          {row.host}
        </Text>
      </td>
      <td style={findingCellStyle}>
        <Text as="span" textVariant="body-default-s" style={wrapStyle}>
          {row.match}
        </Text>
      </td>
      <td style={findingCellStyle}>
        <Text as="span" textVariant="body-default-s" style={wrapStyle}>
          {row.context}
        </Text>
      </td>
    </tr>
  );
}
