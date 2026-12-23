import * as React from "react";

interface RichBlockErrorBoundaryProps {
  fallback: React.ReactNode;
  children: React.ReactNode;
}

interface RichBlockErrorBoundaryState {
  hasError: boolean;
}

/**
 * Isolates runtime rendering errors to a single rich block (Spec 016 Property 1 / Non-Functional 2.1)
 * so one malformed block degrades to source without affecting sibling blocks or the transcript.
 */
export class RichBlockErrorBoundary extends React.Component<
  RichBlockErrorBoundaryProps,
  RichBlockErrorBoundaryState
> {
  state: RichBlockErrorBoundaryState = { hasError: false };

  static getDerivedStateFromError(): RichBlockErrorBoundaryState {
    return { hasError: true };
  }

  render() {
    if (this.state.hasError) {
      return this.props.fallback;
    }
    return this.props.children;
  }
}
