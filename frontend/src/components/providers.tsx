"use client";

import {
  DataThemeProvider,
  IconProvider,
  ThemeProvider,
  ToastProvider,
} from "@once-ui-system/core";
import { LayoutProvider } from "@once-ui-system/core/next";
import { dataStyle, style } from "../../once-ui.config";
import type { MultiCrawlerApi } from "@/lib/ipc/api";
import { MultiCrawlerApiProvider } from "@/lib/ipc/api-context";
import { AppStoreProvider } from "@/lib/store/app-store";

export function Providers({
  children,
  api,
}: {
  children: React.ReactNode;
  api?: MultiCrawlerApi;
}) {
  return (
    <LayoutProvider>
      <ThemeProvider {...style}>
        <DataThemeProvider {...dataStyle}>
          <ToastProvider>
            <IconProvider>
              <MultiCrawlerApiProvider api={api}>
                <AppStoreProvider>{children}</AppStoreProvider>
              </MultiCrawlerApiProvider>
            </IconProvider>
          </ToastProvider>
        </DataThemeProvider>
      </ThemeProvider>
    </LayoutProvider>
  );
}
