"use client";

import {
  Column,
  Heading,
  Input,
  Row,
  Switch,
  Text,
  Textarea,
} from "@once-ui-system/core";
import type { SiteSummary } from "@/lib/ipc/types";
import type {
  SiteFormErrors,
  SiteFormValues,
  SiteStringFieldKey,
} from "@/lib/ipc/validation";
import { CRAWL_FIELD_HELP, scopeSentence } from "./crawl-fields";

export const ROBOTS_OFF_COPY =
  "Off by default. Makes no robots.txt request; robots.txt is never fetched.";
export const ROBOTS_ON_COPY =
  "Honors robots.txt disallow rules and Crawl-delay for pages, assets, redirect targets, and browser-rendered requests. The larger of request delay and Crawl-delay applies per origin.";

export interface CrawlSettingsSectionProps {
  values: SiteFormValues;
  errors: SiteFormErrors;
  savedSite: SiteSummary | null;
  disabled?: boolean;
  onFieldChange: (field: SiteStringFieldKey, value: string) => void;
  onRobotsChange: (checked: boolean) => void;
}

export function CrawlSettingsSection({
  values,
  errors,
  savedSite,
  disabled = false,
  onFieldChange,
  onRobotsChange,
}: CrawlSettingsSectionProps) {
  return (
    <Column fillWidth gap="16">
      <Heading as="h2" textVariant="display-strong-xs">
        Crawl
      </Heading>

      {savedSite ? (
        <Column
          fillWidth
          background="page"
          border
          radius="m"
          padding="12"
          gap="4"
        >
          <Text textVariant="label-strong-s">Crawl scope</Text>
          <Text textVariant="body-default-s" onBackground="brand-medium">
            {savedSite.registrable_domain}
          </Text>
          <Text textVariant="body-default-s">{scopeSentence()}</Text>
          <Text textVariant="body-default-xs" onBackground="neutral-weak">
            This scope uses the registrable domain computed by the backend from
            the saved root URL.
          </Text>
        </Column>
      ) : null}

      <Input
        id="site-root_url"
        label="Root URL"
        placeholder="https://site.example.test/"
        value={values.root_url}
        disabled={disabled}
        onChange={(event) => onFieldChange("root_url", event.target.value)}
        error={Boolean(errors.root_url)}
        errorMessage={errors.root_url}
        description={CRAWL_FIELD_HELP.root_url}
      />

      <Row gap="16" wrap fillWidth>
        <Column flex={1} minWidth="12rem">
          <Input
            id="site-per_site_concurrency"
            label="Per-site concurrency"
            inputMode="numeric"
            value={values.per_site_concurrency}
            disabled={disabled}
            onChange={(event) =>
              onFieldChange("per_site_concurrency", event.target.value)
            }
            error={Boolean(errors.per_site_concurrency)}
            errorMessage={errors.per_site_concurrency}
            description={CRAWL_FIELD_HELP.per_site_concurrency}
          />
        </Column>
        <Column flex={1} minWidth="12rem">
          <Input
            id="site-request_delay_ms"
            label="Request delay (ms)"
            inputMode="numeric"
            value={values.request_delay_ms}
            disabled={disabled}
            onChange={(event) =>
              onFieldChange("request_delay_ms", event.target.value)
            }
            error={Boolean(errors.request_delay_ms)}
            errorMessage={errors.request_delay_ms}
            description={CRAWL_FIELD_HELP.request_delay_ms}
          />
        </Column>
      </Row>

      <Row gap="16" wrap fillWidth>
        <Column flex={1} minWidth="12rem" gap="4">
          <Input
            id="site-max_depth"
            label="Maximum depth"
            inputMode="numeric"
            value={values.max_depth}
            disabled={disabled}
            onChange={(event) => onFieldChange("max_depth", event.target.value)}
            error={Boolean(errors.max_depth)}
            errorMessage={errors.max_depth}
            description={CRAWL_FIELD_HELP.max_depth}
          />
          {values.max_depth.trim() === "0" ? (
            <Text textVariant="body-default-xs" onBackground="warning-medium">
              0 means unlimited depth.
            </Text>
          ) : null}
        </Column>
        <Column flex={1} minWidth="12rem" gap="4">
          <Input
            id="site-max_pages"
            label="Maximum pages"
            inputMode="numeric"
            value={values.max_pages}
            disabled={disabled}
            onChange={(event) => onFieldChange("max_pages", event.target.value)}
            error={Boolean(errors.max_pages)}
            errorMessage={errors.max_pages}
            description={CRAWL_FIELD_HELP.max_pages}
          />
          {values.max_pages.trim() === "0" ? (
            <Text textVariant="body-default-xs" onBackground="warning-medium">
              0 means unlimited pages.
            </Text>
          ) : null}
        </Column>
      </Row>

      <Textarea
        id="site-url_include_patterns"
        label="URL include patterns"
        value={values.url_include_patterns}
        disabled={disabled}
        onChange={(event) =>
          onFieldChange("url_include_patterns", event.target.value)
        }
        error={Boolean(errors.url_include_patterns)}
        errorMessage={errors.url_include_patterns}
        description={CRAWL_FIELD_HELP.url_include_patterns}
        lines={{ min: 2, max: 6 }}
      />

      <Textarea
        id="site-url_exclude_patterns"
        label="URL exclude patterns"
        value={values.url_exclude_patterns}
        disabled={disabled}
        onChange={(event) =>
          onFieldChange("url_exclude_patterns", event.target.value)
        }
        error={Boolean(errors.url_exclude_patterns)}
        errorMessage={errors.url_exclude_patterns}
        description={CRAWL_FIELD_HELP.url_exclude_patterns}
        lines={{ min: 2, max: 6 }}
      />

      <Column fillWidth gap="4">
        <Switch
          id="site-respect_robots_txt"
          checked={values.respect_robots_txt}
          disabled={disabled}
          onCheckedChange={onRobotsChange}
          label="Respect robots.txt"
          description={
            values.respect_robots_txt ? ROBOTS_ON_COPY : ROBOTS_OFF_COPY
          }
        />
      </Column>
    </Column>
  );
}
