import { Column, Heading, Text } from "@once-ui-system/core";
import type { ReactNode } from "react";

export function ViewShell({
  title,
  description,
  children,
}: {
  title: string;
  description: string;
  children?: ReactNode;
}) {
  return (
    <Column gap="24" fillWidth>
      <Column gap="8">
        <Text textVariant="label-default-s" onBackground="brand-medium">
          MULTICRAWLER
        </Text>
        <Heading as="h1" textVariant="display-strong-xs">
          {title}
        </Heading>
        <Text textVariant="body-default-m" onBackground="neutral-weak">
          {description}
        </Text>
      </Column>
      {children}
    </Column>
  );
}
