"use client";

import { Button, Column, Feedback, Row, Tag, Text } from "@once-ui-system/core";
import { useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { NoSitesEmptyState } from "@/features/runs/EmptyStates";
import type { SiteSummary } from "@/lib/ipc/types";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { useAppStore } from "@/lib/store/app-store";
import { DeleteSiteDialog } from "./DeleteSiteDialog";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

export function SiteList({ navigate }: { navigate?: (route: Route) => void }) {
  const { state } = useAppStore();
  const [siteToDelete, setSiteToDelete] = useState<SiteSummary | null>(null);
  const go = navigate ?? defaultNavigate;

  return (
    <ViewShell
      title="Sites"
      description="Saved site configurations and their crawl scope."
    >
      <Row fillWidth horizontal="between" vertical="center" gap="12" wrap>
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          {state.sites.length} saved {state.sites.length === 1 ? "site" : "sites"}
        </Text>
        <Button
          id="mc-site-new"
          variant="primary"
          prefixIcon="plus"
          label="New site"
          onClick={() => go({ view: "site-new" })}
        />
      </Row>

      {state.loading && state.sites.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading saved sites…
        </Text>
      ) : null}
      {state.error ? (
        <Feedback tone="danger" title="Could not load sites" description={state.error} />
      ) : null}
      {!state.loading && !state.error && state.sites.length === 0 ? (
        <NoSitesEmptyState />
      ) : null}

      {state.sites.length > 0 ? (
        <Column fillWidth border radius="l" paddingX="16" paddingY="4">
          {state.sites.map((site, index) => (
            <Column
              key={site.site_id}
              fillWidth
              gap="8"
              paddingY="12"
              borderTop={index > 0}
            >
              <Row fillWidth gap="12" vertical="center" horizontal="between" wrap>
                <Column gap="4" flex={1} minWidth="12rem">
                  <Row gap="8" vertical="center" wrap>
                    <Text textVariant="body-strong-m">{site.name}</Text>
                    <Tag size="s" label={site.registrable_domain} tone="brand" />
                  </Row>
                  <Text
                    textVariant="body-default-s"
                    onBackground="neutral-weak"
                    style={{ overflowWrap: "anywhere" }}
                  >
                    {site.root_url}
                  </Text>
                  <Text textVariant="label-default-xs" onBackground="neutral-weak">
                    {site.per_site_concurrency} concurrent · {site.request_delay_ms} ms delay · depth {site.max_depth} · {site.max_pages} pages
                  </Text>
                </Column>
                <Row gap="8" vertical="center">
                  <Button
                    id={`mc-site-edit-${site.site_id}`}
                    variant="secondary"
                    size="s"
                    label="Edit"
                    onClick={() => go({ view: "site", siteId: site.site_id })}
                  />
                  <Button
                    id={`mc-site-delete-${site.site_id}`}
                    variant="secondary"
                    tone="danger"
                    size="s"
                    label="Delete"
                    onClick={() => setSiteToDelete(site)}
                  />
                </Row>
              </Row>
            </Column>
          ))}
        </Column>
      ) : null}

      {siteToDelete ? (
        <DeleteSiteDialog
          key={siteToDelete.site_id}
          site={siteToDelete}
          open
          onClose={() => setSiteToDelete(null)}
        />
      ) : null}
    </ViewShell>
  );
}
