"use client";

import { Column, Heading, RadioGroup, Text } from "@once-ui-system/core";
import type { JsMode } from "@/lib/ipc/types";

export const JS_MODE_HELP =
  "Browser rendering blocks requests outside the registrable domain, to excluded hosts, or blocked by robots.txt when robots is on; only in-scope resources needed to render the page may load.";

export interface JsModeOption {
  value: JsMode;
  label: string;
  description: string;
}

export const JS_MODE_OPTIONS: ReadonlyArray<JsModeOption> = [
  {
    value: "auto",
    label: "Auto (default)",
    description:
      "Uses HTTP first and renders pages detected as empty JavaScript app shells; falls back to HTTP with a warning if no browser is installed.",
  },
  {
    value: "never",
    label: "Never",
    description: "Uses HTTP only and never launches a browser.",
  },
  {
    value: "always",
    label: "Always",
    description:
      "Renders every page in an installed browser; requires Chrome, Edge, or Chromium and fails with a browser-unavailable error when none is installed.",
  },
];

export function jsModeDescription(mode: JsMode): string {
  return (
    JS_MODE_OPTIONS.find((option) => option.value === mode)?.description ?? ""
  );
}

export interface RenderingSettingsSectionProps {
  value: JsMode;
  error?: string;
  disabled?: boolean;
  onChange: (mode: JsMode) => void;
}

export function RenderingSettingsSection({
  value,
  error,
  disabled = false,
  onChange,
}: RenderingSettingsSectionProps) {
  return (
    <Column fillWidth gap="12">
      <Heading as="h2" textVariant="display-strong-xs">
        Rendering
      </Heading>
      <RadioGroup
        label="JavaScript rendering mode"
        options={JS_MODE_OPTIONS.map((option) => ({ ...option }))}
        value={value}
        disabled={disabled}
        onValueChange={(next) => onChange(next as JsMode)}
        error={Boolean(error)}
        errorMessage={error}
      />
      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        {JS_MODE_HELP}
      </Text>
    </Column>
  );
}
