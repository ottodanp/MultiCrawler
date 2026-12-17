"use client";

import { Button, Column, Feedback, Input, Row, Text } from "@once-ui-system/core";

export const OUTPUT_ROOT_COPY =
  "New runs and batches use the selected output root only after you click Save. Existing run outputs are not moved or changed.";
export const OUTPUT_ROOT_READONLY_NOTE =
  "The path is read-only. Use Change folder to choose another directory.";

export interface OutputRootFieldProps {
  /** Draft root shown in the read-only field (saved root or a folder just picked). */
  value: string;
  /** Last saved root, used only to call out an unsaved picker selection. */
  savedValue?: string;
  disabled?: boolean;
  pending?: boolean;
  /** Backend validation error mapped to output_root. */
  error?: string | null;
  pickerError?: string | null;
  pickerNote?: string | null;
  onChangeFolder: () => void;
}

export function OutputRootField({
  value,
  savedValue,
  disabled = false,
  pending = false,
  error = null,
  pickerError = null,
  pickerNote = null,
  onChangeFolder,
}: OutputRootFieldProps) {
  const unsavedSelection = savedValue !== undefined && value !== savedValue;

  return (
    <Column fillWidth gap="8">
      <div id="settings-output-root">
        <Input
          id="mc-settings-output-root"
          label="Output root"
          value={value}
          readOnly
          disabled={disabled}
          error={Boolean(error)}
          errorMessage={error ?? undefined}
          description={OUTPUT_ROOT_COPY}
        />
      </div>
      <Row gap="8" wrap vertical="center">
        <Button
          type="button"
          variant="secondary"
          prefixIcon="folder"
          label="Change folder"
          aria-label="Change folder"
          loading={pending}
          disabled={disabled || pending}
          onClick={onChangeFolder}
        />
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          {OUTPUT_ROOT_READONLY_NOTE}
        </Text>
      </Row>
      {unsavedSelection ? (
        <Text textVariant="body-default-xs" onBackground="warning-medium">
          Selected folder is not saved yet. Click Save to use it for new runs;
          existing run outputs are unchanged.
        </Text>
      ) : null}
      {pickerNote ? (
        <Text
          role="status"
          textVariant="body-default-xs"
          onBackground="neutral-weak"
        >
          {pickerNote}
        </Text>
      ) : null}
      {pickerError ? (
        <Feedback
          tone="danger"
          title="Could not choose folder"
          description={pickerError}
        />
      ) : null}
    </Column>
  );
}
