import { isCmdError } from "./api";
import type { JsMode } from "./types";

export const JS_MODES = ["auto", "never", "always"] as const satisfies readonly JsMode[];

export type SiteStringFieldKey =
  | "name"
  | "root_url"
  | "per_site_concurrency"
  | "request_delay_ms"
  | "max_depth"
  | "max_pages"
  | "url_include_patterns"
  | "url_exclude_patterns";

export type SiteOptionFieldKey =
  | "js_mode"
  | "save_raw_responses"
  | "mirror_site"
  | "browser_fallback_enabled"
  | "pattern_set_ids"
  | "respect_robots_txt";

export type SiteFieldKey = SiteStringFieldKey | SiteOptionFieldKey;

export const SITE_FIELD_KEYS: readonly SiteFieldKey[] = [
  "name",
  "root_url",
  "per_site_concurrency",
  "request_delay_ms",
  "max_depth",
  "max_pages",
  "url_include_patterns",
  "url_exclude_patterns",
  "js_mode",
  "save_raw_responses",
  "mirror_site",
  "browser_fallback_enabled",
  "pattern_set_ids",
  "respect_robots_txt",
];

export interface SiteFormValues {
  name: string;
  root_url: string;
  per_site_concurrency: string;
  request_delay_ms: string;
  max_depth: string;
  max_pages: string;
  url_include_patterns: string;
  url_exclude_patterns: string;
  respect_robots_txt: boolean;
  js_mode: JsMode;
  save_raw_responses: boolean;
  mirror_site: boolean;
  browser_fallback_enabled: boolean;
  pattern_set_ids: string[];
}

export type SiteFormErrors = Partial<Record<SiteFieldKey, string>>;

export interface SiteValidationResult {
  ok: boolean;
  errors: SiteFormErrors;
}

export function splitPatternLines(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

export function joinPatternLines(patterns: readonly string[]): string {
  return patterns.join("\n");
}

function parseIntegerInRange(
  raw: string,
  label: string,
  min: number,
  max: number,
  unit?: string,
): { value?: number; error?: string } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { error: `${label} is required.` };
  }
  if (!/^-?\d+$/.test(trimmed)) {
    return { error: `${label} must be a whole number${unit ? ` (${unit})` : ""}.` };
  }
  const value = Number.parseInt(trimmed, 10);
  if (value < min || value > max) {
    const formattedMin = min.toLocaleString("en-US");
    const formattedMax = max.toLocaleString("en-US");
    return {
      error: `${label} must be between ${formattedMin} and ${formattedMax}${unit ? ` ${unit}` : ""}.`,
    };
  }
  return { value };
}

function validateRootUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "Root URL is required.";
  }
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return "Enter a valid http or https URL.";
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    return "Root URL must use http or https.";
  }
  if (url.username || url.password) {
    return "Root URL must not include credentials.";
  }
  if (url.hash) {
    return "Root URL must not include a fragment.";
  }
  if (!url.hostname) {
    return "Enter a valid http or https URL.";
  }
  return null;
}

export function validateSiteForm(values: SiteFormValues): SiteValidationResult {
  const errors: SiteFormErrors = {};

  if (!values.name.trim()) {
    errors.name = "Site name is required.";
  }

  const rootUrlError = validateRootUrl(values.root_url);
  if (rootUrlError) {
    errors.root_url = rootUrlError;
  }

  const concurrency = parseIntegerInRange(
    values.per_site_concurrency,
    "Per-site concurrency",
    1,
    32,
  );
  if (concurrency.error) {
    errors.per_site_concurrency = concurrency.error;
  }

  const delay = parseIntegerInRange(
    values.request_delay_ms,
    "Request delay",
    0,
    60000,
    "ms",
  );
  if (delay.error) {
    errors.request_delay_ms = delay.error;
  }

  const depth = parseIntegerInRange(values.max_depth, "Maximum depth", 0, 50);
  if (depth.error) {
    errors.max_depth = depth.error;
  }

  const pages = parseIntegerInRange(
    values.max_pages,
    "Maximum pages",
    0,
    1000000,
  );
  if (pages.error) {
    errors.max_pages = pages.error;
  }

  if (!(JS_MODES as readonly string[]).includes(values.js_mode)) {
    errors.js_mode = "Choose auto, never, or always.";
  }

  return { ok: Object.keys(errors).length === 0, errors };
}

export function parseValidatedInteger(raw: string, fallback: number): number {
  const trimmed = raw.trim();
  if (!/^-?\d+$/.test(trimmed)) {
    return fallback;
  }
  const value = Number.parseInt(trimmed, 10);
  return Number.isFinite(value) ? value : fallback;
}

export function mapCmdErrorToSiteErrors(error: unknown): {
  fieldErrors: SiteFormErrors;
  formError: string | null;
} {
  if (isCmdError(error)) {
    if (
      error.field &&
      (SITE_FIELD_KEYS as readonly string[]).includes(error.field)
    ) {
      return {
        fieldErrors: { [error.field as SiteFieldKey]: error.message },
        formError: null,
      };
    }
    return { fieldErrors: {}, formError: error.message };
  }
  if (error instanceof Error) {
    return { fieldErrors: {}, formError: error.message };
  }
  return { fieldErrors: {}, formError: "Unexpected backend error" };
}
