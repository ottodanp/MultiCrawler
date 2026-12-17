import type { SiteInput, SiteSummary } from "@/lib/ipc/types";
import {
  joinPatternLines,
  parseValidatedInteger,
  splitPatternLines,
  type SiteFormValues,
} from "@/lib/ipc/validation";

export const CRAWL_LIMITS = {
  per_site_concurrency: { min: 1, max: 32, defaultValue: 4 },
  request_delay_ms: { min: 0, max: 60000, defaultValue: 0 },
  max_depth: { min: 0, max: 50, defaultValue: 5 },
  max_pages: { min: 0, max: 1000000, defaultValue: 10000 },
} as const;

export const SITE_DEFAULTS = {
  per_site_concurrency: CRAWL_LIMITS.per_site_concurrency.defaultValue,
  request_delay_ms: CRAWL_LIMITS.request_delay_ms.defaultValue,
  max_depth: CRAWL_LIMITS.max_depth.defaultValue,
  max_pages: CRAWL_LIMITS.max_pages.defaultValue,
  url_include_patterns: [] as string[],
  url_exclude_patterns: [] as string[],
  respect_robots_txt: false,
  js_mode: "auto",
  save_raw_responses: false,
  mirror_site: false,
  browser_fallback_enabled: true,
  pattern_set_ids: [] as string[],
} as const;

export const EMPTY_SITE_FORM_VALUES: SiteFormValues = {
  name: "",
  root_url: "",
  per_site_concurrency: String(SITE_DEFAULTS.per_site_concurrency),
  request_delay_ms: String(SITE_DEFAULTS.request_delay_ms),
  max_depth: String(SITE_DEFAULTS.max_depth),
  max_pages: String(SITE_DEFAULTS.max_pages),
  url_include_patterns: "",
  url_exclude_patterns: "",
  respect_robots_txt: SITE_DEFAULTS.respect_robots_txt,
  js_mode: SITE_DEFAULTS.js_mode,
  save_raw_responses: SITE_DEFAULTS.save_raw_responses,
  mirror_site: SITE_DEFAULTS.mirror_site,
  browser_fallback_enabled: SITE_DEFAULTS.browser_fallback_enabled,
  pattern_set_ids: [...SITE_DEFAULTS.pattern_set_ids],
};

export function siteFormValuesFromSite(
  site?: SiteSummary | null,
): SiteFormValues {
  if (!site) {
    return {
      ...EMPTY_SITE_FORM_VALUES,
      pattern_set_ids: [...EMPTY_SITE_FORM_VALUES.pattern_set_ids],
    };
  }
  return {
    name: site.name,
    root_url: site.root_url,
    per_site_concurrency: String(site.per_site_concurrency),
    request_delay_ms: String(site.request_delay_ms),
    max_depth: String(site.max_depth),
    max_pages: String(site.max_pages),
    url_include_patterns: joinPatternLines(site.url_include_patterns),
    url_exclude_patterns: joinPatternLines(site.url_exclude_patterns),
    respect_robots_txt:
      site.respect_robots_txt ?? SITE_DEFAULTS.respect_robots_txt,
    js_mode: site.js_mode ?? SITE_DEFAULTS.js_mode,
    save_raw_responses:
      site.save_raw_responses ?? SITE_DEFAULTS.save_raw_responses,
    mirror_site: site.mirror_site ?? SITE_DEFAULTS.mirror_site,
    browser_fallback_enabled:
      site.browser_fallback_enabled ?? SITE_DEFAULTS.browser_fallback_enabled,
    pattern_set_ids: [...(site.pattern_set_ids ?? SITE_DEFAULTS.pattern_set_ids)],
  };
}

export function siteInputFromForm(
  values: SiteFormValues,
  baseSite?: SiteSummary | null,
): SiteInput {
  return {
    site_id: baseSite?.site_id ?? null,
    name: values.name.trim(),
    root_url: values.root_url.trim(),
    per_site_concurrency: parseValidatedInteger(
      values.per_site_concurrency,
      SITE_DEFAULTS.per_site_concurrency,
    ),
    request_delay_ms: parseValidatedInteger(
      values.request_delay_ms,
      SITE_DEFAULTS.request_delay_ms,
    ),
    max_depth: parseValidatedInteger(
      values.max_depth,
      SITE_DEFAULTS.max_depth,
    ),
    max_pages: parseValidatedInteger(
      values.max_pages,
      SITE_DEFAULTS.max_pages,
    ),
    url_include_patterns: splitPatternLines(values.url_include_patterns),
    url_exclude_patterns: splitPatternLines(values.url_exclude_patterns),
    respect_robots_txt: values.respect_robots_txt,
    js_mode: values.js_mode,
    save_raw_responses: values.save_raw_responses,
    mirror_site: values.mirror_site,
    browser_fallback_enabled: values.browser_fallback_enabled,
    pattern_set_ids: [...values.pattern_set_ids],
  };
}

export function scopeSentence(): string {
  return "crawls the registrable domain and all subdomains; the root host cannot be excluded.";
}

export const CRAWL_FIELD_HELP = {
  root_url: "HTTP or HTTPS start URL. Scope is derived from its registrable domain.",
  per_site_concurrency:
    "Maximum in-flight HTTP page and asset requests for this run (1-32, default 4).",
  request_delay_ms:
    "Minimum spacing between request starts to the same origin, 0-60,000 ms (default 0).",
  max_depth:
    "Link depth to follow from the root, 0-50 (default 5). 0 means unlimited.",
  max_pages:
    "Unique in-scope page URLs eligible for fetch, 0-1,000,000 (default 10,000). 0 means unlimited.",
  url_include_patterns:
    "Rust regexes tested against normalized URLs, one per line. Empty includes all in-scope URLs. Exclude patterns win when both match.",
  url_exclude_patterns:
    "Rust regexes tested against normalized URLs, one per line. Matching URLs are skipped and recorded. Exclude wins over include when both match.",
} as const;
