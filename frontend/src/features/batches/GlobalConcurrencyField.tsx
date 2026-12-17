"use client";

import { Input } from "@once-ui-system/core";

export const GLOBAL_CONCURRENCY_COPY =
  "Global concurrency applies across every active run and must be between 1 and 128. Lowering the limit takes effect as in-flight requests finish.";

export function validateGlobalConcurrency(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "Global concurrency is required.";
  }
  if (!/^-?\d+$/.test(trimmed)) {
    return "Global concurrency must be a whole number.";
  }
  const value = Number.parseInt(trimmed, 10);
  if (!Number.isFinite(value) || value < 1 || value > 128) {
    return "Global concurrency must be between 1 and 128.";
  }
  return null;
}

export function parseGlobalConcurrency(raw: string): number | null {
  if (validateGlobalConcurrency(raw) !== null) {
    return null;
  }
  return Number.parseInt(raw.trim(), 10);
}

export interface GlobalConcurrencyFieldProps {
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  id?: string;
  /** Backend field error; local range validation still applies while editing. */
  error?: string | null;
}

export function GlobalConcurrencyField({
  value,
  onChange,
  disabled = false,
  id = "batch-global-concurrency",
  error: backendError = null,
}: GlobalConcurrencyFieldProps) {
  const localError = validateGlobalConcurrency(value);
  const error = backendError ?? localError;
  return (
    <Input
      id={id}
      label="Global concurrency"
      inputMode="numeric"
      value={value}
      disabled={disabled}
      onChange={(event) => onChange(event.target.value)}
      error={Boolean(error)}
      errorMessage={error ?? undefined}
      description={GLOBAL_CONCURRENCY_COPY}
    />
  );
}
