"use client";

import { Column, Heading, Switch, Text } from "@once-ui-system/core";
import type { SiteSummary } from "@/lib/ipc/types";
import type { SiteFormErrors, SiteFormValues } from "@/lib/ipc/validation";
import { CookieImportField } from "./CookieImportField";

export const BROWSER_FALLBACK_PROFILE_COPY =
  "Each site keeps its own dedicated persistent browser profile outside run folders. A visible browser window opens only after you explicitly ask to open browser and verify; it never opens automatically.";
export const BROWSER_FALLBACK_ON_COPY =
  "Browser fallback is on: detected challenges pause only the affected run in awaiting_verification so you can complete verification or log in inside that window.";
export const BROWSER_FALLBACK_OFF_COPY =
  "Browser fallback is off: challenged URLs are skipped as blocked_challenge and the run finishes with errors as completed_with_errors instead of opening a verification window or entering the verification queue.";

export interface SessionSettingsSectionProps {
  values: SiteFormValues;
  errors: SiteFormErrors;
  savedSite: SiteSummary | null;
  disabled?: boolean;
  onBrowserFallbackChange: (checked: boolean) => void;
}

export function SessionSettingsSection({
  values,
  errors,
  savedSite,
  disabled = false,
  onBrowserFallbackChange,
}: SessionSettingsSectionProps) {
  const fallbackEnabled = values.browser_fallback_enabled;

  return (
    <Column fillWidth gap="16">
      <Heading as="h2" textVariant="display-strong-xs">
        Session
      </Heading>

      <Column fillWidth gap="8">
        <Switch
          id="site-browser_fallback_enabled"
          checked={fallbackEnabled}
          disabled={disabled}
          onCheckedChange={onBrowserFallbackChange}
          label="Browser fallback"
          description={BROWSER_FALLBACK_PROFILE_COPY}
          error={Boolean(errors.browser_fallback_enabled)}
          errorMessage={errors.browser_fallback_enabled}
        />
        <Text
          textVariant="body-default-s"
          onBackground={
            fallbackEnabled ? "neutral-medium" : "warning-medium"
          }
        >
          {fallbackEnabled ? BROWSER_FALLBACK_ON_COPY : BROWSER_FALLBACK_OFF_COPY}
        </Text>
      </Column>

      <CookieImportField
        siteId={savedSite?.site_id ?? null}
        disabled={disabled}
      />
    </Column>
  );
}
