"use client";

import { Column, Feedback } from "@once-ui-system/core";
import type { RunConfigSnapshot, RunSummary } from "@/lib/ipc/types";
import { scopeLabel } from "./run-state";

export interface OverviewWarningsProps {
  run: RunSummary;
  config: RunConfigSnapshot | null;
}

interface OverviewWarning {
  key: string;
  tone: "info" | "warning" | "danger";
  title: string;
  description: string;
}

export function OverviewWarnings({ run, config }: OverviewWarningsProps) {
  const warnings: OverviewWarning[] = [];

  if (config) {
    warnings.push({
      key: "scope",
      tone: "info",
      title: "Effective scope",
      description:
        config.scope === "host_exact"
          ? `${config.registrable_domain}: ${scopeLabel(config.scope)}.`
          : `${config.registrable_domain}: ${scopeLabel(config.scope)}; the root host cannot be excluded.`,
    });
    warnings.push({
      key: "robots",
      tone: "info",
      title: config.respect_robots_txt
        ? "robots.txt is on"
        : "robots.txt is off",
      description: config.respect_robots_txt
        ? "robots.txt disallow rules and Crawl-delay are honored for pages, assets, redirect targets, and browser-rendered requests."
        : "No robots.txt request is made for this run.",
    });
    const patternCount =
      config.url_include_patterns.length + config.url_exclude_patterns.length;
    if (patternCount > 0) {
      warnings.push({
        key: "url-patterns",
        tone: "warning",
        title: "URL patterns are active",
        description: `${config.url_include_patterns.length} include and ${config.url_exclude_patterns.length} exclude pattern(s) filter which URLs are crawled; excluded URLs are skipped and recorded.`,
      });
    }
    if (config.pattern_sets.length > 0) {
      const rules = config.pattern_sets.reduce(
        (total, set) => total + set.patterns.length,
        0,
      );
      warnings.push({
        key: "patterns",
        tone: "warning",
        title: `${config.pattern_sets.length} pattern set(s) active`,
        description: `${rules} pattern(s) scan successful in-scope textual pages; matches are written to flags/matches.jsonl and scan coverage appears in the Findings tab. Matches from excluded hosts are withheld.`,
      });
    }
  }

  // Known contract limitation: only aggregate skipped/failed progress counts
  // are exposed, not per-reason manifest counts (robots skips, challenge
  // blocks, or pattern-filtered URLs).
  if (run.progress.skipped > 0) {
    warnings.push({
      key: "skipped",
      tone: "warning",
      title: `${run.progress.skipped} skipped or blocked URL(s)`,
      description:
        "Skipped URLs include robots.txt skips, URL pattern filters, and challenge blocks. See the run log for details.",
    });
  }

  if (run.progress.failed > 0) {
    warnings.push({
      key: "failed",
      tone: "warning",
      title: `${run.progress.failed} failed request(s)`,
      description:
        "Some URLs failed during the run. See the run log and error summary for details.",
    });
  }

  if (warnings.length === 0) {
    return null;
  }

  return (
    <Column fillWidth gap="8" aria-label="Run warnings and effective settings">
      {warnings.map((warning) => (
        <Feedback
          key={warning.key}
          tone={warning.tone}
          title={warning.title}
          description={warning.description}
        />
      ))}
    </Column>
  );
}
