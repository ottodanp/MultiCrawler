import "@once-ui-system/core/css/styles.css";
import "@once-ui-system/core/css/tokens.css";
import "./globals.css";

import { Column, ThemeInit } from "@once-ui-system/core";
import type { Metadata } from "next";
import localFont from "next/font/local";
import type { CSSProperties } from "react";
import { dataStyle, style } from "../../once-ui.config";
import { Providers } from "@/components/providers";

// Bundled local font files keep the export free of remote font requests.
const headingFont = localFont({
  src: "../fonts/SpaceGrotesk-latin.woff2",
  variable: "--font-heading",
  weight: "300 700",
  style: "normal",
  display: "swap",
});

const bodyFont = localFont({
  src: "../fonts/IBMPlexSans-latin.woff2",
  variable: "--font-body",
  weight: "100 700",
  style: "normal",
  display: "swap",
});

const monoFont = localFont({
  src: [
    {
      path: "../fonts/IBMPlexMono-400-latin.woff2",
      weight: "400",
      style: "normal",
    },
    {
      path: "../fonts/IBMPlexMono-500-latin.woff2",
      weight: "500",
      style: "normal",
    },
  ],
  variable: "--font-code",
  display: "swap",
});

const fontVariables = [
  headingFont.variable,
  bodyFont.variable,
  monoFont.variable,
].join(" ");

export const metadata: Metadata = {
  title: {
    default: "MultiCrawler",
    template: "%s | MultiCrawler",
  },
  description: "Local desktop operations console for MultiCrawler runs.",
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html
      lang="en"
      suppressHydrationWarning
      className={fontVariables}
      style={{ "--font-label": "var(--font-body)" } as CSSProperties}
    >
      <head>
        <ThemeInit config={style} dataStyle={dataStyle} />
      </head>
      <Providers>
        <Column
          as="body"
          background="page"
          fillWidth
          margin="0"
          padding="0"
          minHeight="100vh"
        >
          {children}
        </Column>
      </Providers>
    </html>
  );
}
