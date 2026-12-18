/**
 * One surface's error boundary (A2UI/AD-13, INV-6, C1).
 *
 * The shell's `Slot` has no boundary by design (A-15), so every surface brings its own: a render
 * fault in one agent-authored surface blanks that surface alone and is written to `keeper.log`,
 * while its neighbours and the app keep running. A newer revision tries again.
 */
import { Component, type ErrorInfo, type ReactNode } from "react";

export const RENDER_FAILED = "RENDER_FAILED";

interface SurfaceErrorBoundaryProps {
  surfaceId: string;
  /** The revision drawn; a change clears a failure so the new revision can render. */
  revision: number;
  onRenderError: (error: Error, info: ErrorInfo) => void;
  children: ReactNode;
}

interface SurfaceErrorBoundaryState {
  failed: boolean;
}

export class SurfaceErrorBoundary extends Component<
  SurfaceErrorBoundaryProps,
  SurfaceErrorBoundaryState
> {
  override state: SurfaceErrorBoundaryState = { failed: false };

  static getDerivedStateFromError(): SurfaceErrorBoundaryState {
    return { failed: true };
  }

  override componentDidCatch(error: Error, info: ErrorInfo): void {
    this.props.onRenderError(error, info);
  }

  override componentDidUpdate(previous: SurfaceErrorBoundaryProps): void {
    if (this.state.failed && previous.revision !== this.props.revision) {
      this.setState({ failed: false });
    }
  }

  override render(): ReactNode {
    if (this.state.failed) {
      return (
        <div
          role="alert"
          data-a2ui-surface-error={this.props.surfaceId}
          className="rounded-md border border-destructive bg-card p-3 text-sm text-destructive"
        >
          This agent surface could not be drawn ({RENDER_FAILED},{" "}
          <span className="font-mono">{this.props.surfaceId}</span>).
        </div>
      );
    }
    return this.props.children;
  }
}
