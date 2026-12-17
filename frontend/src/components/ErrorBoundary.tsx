"use client";

import { Button, Column, Feedback, Row, Text } from "@once-ui-system/core";
import {
  Component,
  createRef,
  type ReactNode,
} from "react";
import { routeToHash, type Route } from "@/lib/routing/hash-route";

export const ERROR_BOUNDARY_TITLE = "Something went wrong";
export const ERROR_BOUNDARY_DESCRIPTION =
  "This view could not be displayed. Saved sites, settings, and runs are not changed.";
export const ERROR_BOUNDARY_ACTION = "Return to Dashboard";

export interface ErrorBoundaryProps {
  children: ReactNode;
  /** Changing this key clears a caught error (for example on route change). */
  resetKey?: string;
  /** Called after the fallback is cleared and the Dashboard hash is applied. */
  onReturnToDashboard?: () => void;
}

interface ErrorBoundaryState {
  error: Error | null;
}

function normalizeError(error: unknown): Error {
  if (error instanceof Error) {
    return error;
  }
  if (typeof error === "string") {
    return new Error(error);
  }
  return new Error("Unexpected rendering error");
}

/**
 * Catches thrown render errors in a routed view and renders an accessible
 * fallback with a keyboard-reachable action instead of a blank WebView.
 */
export class ErrorBoundary extends Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { error: null };
  private readonly returnButtonRef = createRef<HTMLButtonElement>();

  private setReturnButtonRef = (node: HTMLButtonElement | null): void => {
    this.returnButtonRef.current = node;
    if (node && this.state.error !== null) {
      node.focus({ preventScroll: true });
    }
  };

  static getDerivedStateFromError(error: unknown): ErrorBoundaryState {
    return { error: normalizeError(error) };
  }

  componentDidUpdate(
    previousProps: ErrorBoundaryProps,
    previousState: ErrorBoundaryState,
  ): void {
    if (
      previousProps.resetKey !== this.props.resetKey &&
      this.state.error !== null
    ) {
      this.setState({ error: null });
      return;
    }
    if (previousState.error === null && this.state.error !== null) {
      this.returnButtonRef.current?.focus({ preventScroll: true });
    }
  }

  private handleReturnToDashboard = (): void => {
    this.setState({ error: null });
    this.props.onReturnToDashboard?.();
    if (typeof window === "undefined") {
      return;
    }
    const dashboardHash = routeToHash({ view: "dashboard" } satisfies Route);
    if (window.location.hash !== dashboardHash) {
      window.location.hash = dashboardHash;
    } else {
      // If the failing view was the Dashboard or the hash is already at the
      // fallback route, still notify the hash router so the shell re-renders.
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    }
  };

  render(): ReactNode {
    if (this.state.error === null) {
      return this.props.children;
    }
    return (
      <Column
        fillWidth
        gap="12"
        data-testid="error-boundary-fallback"
        role="region"
        aria-label="View error recovery"
      >
        <Feedback
          tone="danger"
          title={ERROR_BOUNDARY_TITLE}
          description={ERROR_BOUNDARY_DESCRIPTION}
        />
        <Row gap="8" wrap vertical="center">
          <Button
            ref={this.setReturnButtonRef}
            type="button"
            variant="primary"
            prefixIcon="home"
            label={ERROR_BOUNDARY_ACTION}
            aria-label={ERROR_BOUNDARY_ACTION}
            onClick={this.handleReturnToDashboard}
          />
        </Row>
        <Text
          textVariant="body-default-xs"
          onBackground="neutral-weak"
          style={{ overflowWrap: "anywhere" }}
        >
          Error details: {this.state.error.message}
        </Text>
      </Column>
    );
  }
}
