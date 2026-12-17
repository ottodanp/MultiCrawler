"use client";

import { Column, Feedback, Heading, Switch, Text } from "@once-ui-system/core";
import type { SiteFormErrors, SiteFormValues } from "@/lib/ipc/validation";

export const SAVE_RAW_COPY =
  "Saves raw response bodies only, without headers, under saved/. Pages fetched without an HTTP response are skipped and counted as raw-skipped in run.json.";
export const MIRROR_SITE_COPY =
  "Mirrors pages and assets under URL-path folders in mirror/ without rewriting links. Files for excluded hosts stay on disk and are labeled excluded.";
export const BOTH_OUTPUTS_NOTE =
  "Both outputs are on: each saved page body is stored twice, once as a raw response in saved/ and once in the URL-path mirror.";

export interface OutputSettingsSectionProps {
  values: SiteFormValues;
  errors: SiteFormErrors;
  disabled?: boolean;
  onToggle: (
    field: "save_raw_responses" | "mirror_site",
    checked: boolean,
  ) => void;
}

export function OutputSettingsSection({
  values,
  errors,
  disabled = false,
  onToggle,
}: OutputSettingsSectionProps) {
  return (
    <Column fillWidth gap="12">
      <Heading as="h2" textVariant="display-strong-xs">
        Outputs
      </Heading>
      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        Raw saving and site mirroring are independent toggles and are off by
        default. Flag scanning runs separately.
      </Text>

      <Switch
        id="site-save_raw_responses"
        checked={values.save_raw_responses}
        disabled={disabled}
        onCheckedChange={(checked) => onToggle("save_raw_responses", checked)}
        label="Save raw responses"
        description={SAVE_RAW_COPY}
        error={Boolean(errors.save_raw_responses)}
        errorMessage={errors.save_raw_responses}
      />

      <Switch
        id="site-mirror_site"
        checked={values.mirror_site}
        disabled={disabled}
        onCheckedChange={(checked) => onToggle("mirror_site", checked)}
        label="Mirror site"
        description={MIRROR_SITE_COPY}
        error={Boolean(errors.mirror_site)}
        errorMessage={errors.mirror_site}
      />

      {values.save_raw_responses && values.mirror_site ? (
        <Feedback
          tone="warning"
          title="Duplicate storage"
          description={BOTH_OUTPUTS_NOTE}
        />
      ) : null}
    </Column>
  );
}
