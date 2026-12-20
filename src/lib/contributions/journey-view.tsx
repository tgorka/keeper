/**
 * The River view's binding (journey E02 S2; INV-15, RJ/AD-13): a `React.lazy` wrapper outside
 * `src/components/graph-journey/`, so the journey's code and art stay in their own chunk and no
 * initial chunk (`main`, `capture`, `voice`) holds a module of it (`bun run check:journey-chunks`).
 * Unlike the shell's other views it suspends on its first render; the fallback says what is coming.
 *
 * The shell's view slot has no boundary of its own, so one sits here (as `a2ui/lazy-surface.tsx`
 * does for surfaces): a chunk that fails to load, or a map that throws, blanks this view alone with
 * one sentence and Retry, and is logged.
 */
import {
  Component,
  type ComponentType,
  type ErrorInfo,
  type LazyExoticComponent,
  lazy,
  type ReactNode,
  Suspense,
  useState,
} from "react";
import { logFailure } from "@/lib/failure";

type RiverModule = { default: ComponentType };

const loadRiver = (): Promise<RiverModule> => import("@/components/graph-journey/river-view");
const RiverView = lazy(loadRiver);

/** What shows while the journey's chunk loads. */
export const JOURNEY_LOADING_SENTENCE = "Opening the river map…";
/** What shows when the chunk could not load or the map threw. */
export const JOURNEY_FAILED_SENTENCE = "The river map could not open.";

interface BoundaryProps {
  onRetry(): void;
  children: ReactNode;
}

class JourneyErrorBoundary extends Component<BoundaryProps, { failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error, _info: ErrorInfo): void {
    logFailure("journey.view")(error);
  }

  override render(): ReactNode {
    if (!this.state.failed) return this.props.children;
    return (
      <section
        aria-label="River"
        className="flex min-w-0 flex-1 flex-col items-center justify-center gap-2 p-4 text-sm"
      >
        <p role="alert">{JOURNEY_FAILED_SENTENCE}</p>
        <button
          type="button"
          className="rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring"
          onClick={this.props.onRetry}
        >
          Retry
        </button>
      </section>
    );
  }
}

export function JourneyView({ load }: { load?: () => Promise<RiverModule> }) {
  const [attempt, setAttempt] = useState(0);
  // A fresh `lazy` per Retry: a rejected one keeps its rejection.
  const [View, setView] = useState<LazyExoticComponent<ComponentType>>(() =>
    load === undefined ? RiverView : lazy(load),
  );
  const retry = () => {
    setView(() => lazy(load ?? loadRiver));
    setAttempt((n) => n + 1);
  };
  return (
    <JourneyErrorBoundary key={attempt} onRetry={retry}>
      <Suspense
        fallback={
          <section
            aria-busy="true"
            aria-label="River"
            className="flex min-w-0 flex-1 items-center justify-center p-4 text-muted-foreground text-sm"
          >
            {JOURNEY_LOADING_SENTENCE}
          </section>
        }
      >
        <View />
      </Suspense>
    </JourneyErrorBoundary>
  );
}
