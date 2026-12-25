/**
 * Keeperbook's binding: a `React.lazy` wrapper outside `src/components/keeperbook/`, as
 * `journey-view.tsx` is for the river, so its canvas, its session and its shelf stay out of every
 * first chunk. A chunk that fails to load, or a shelf that throws, blanks this view alone with one
 * sentence and Retry, and is logged; what was written is in the page's draft by then (INV-1).
 */
import {
  Component,
  type ComponentType,
  type LazyExoticComponent,
  lazy,
  type ReactNode,
  Suspense,
  useState,
} from "react";
import { logFailure } from "@/lib/failure";

type LazyView = LazyExoticComponent<ComponentType>;

/** A `lazy` whose import failed keeps its rejection for good, so a failure starts the next one. */
function generation(): LazyView {
  const view: LazyView = lazy(() =>
    import("@/components/keeperbook/keeperbook-view").catch((error: unknown) => {
      nextGeneration(view);
      throw error;
    }),
  );
  return view;
}

let keeperbook = generation();

function nextGeneration(view: LazyView): void {
  if (view === keeperbook) keeperbook = generation();
}

export const KEEPERBOOK_LOADING_SENTENCE = "Opening Keeperbook…";
export const KEEPERBOOK_FAILED_SENTENCE = "Keeperbook could not open.";

interface BoundaryProps {
  view: LazyView;
  onRetry(): void;
  children: ReactNode;
}

class KeeperbookBoundary extends Component<BoundaryProps, { failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error): void {
    nextGeneration(this.props.view);
    logFailure("keeperbook.view")(error);
  }

  override render(): ReactNode {
    if (!this.state.failed) return this.props.children;
    return (
      <section
        aria-label="Keeperbook"
        className="flex min-w-0 flex-1 flex-col items-center justify-center gap-2 p-4 text-sm"
      >
        <p role="alert">{KEEPERBOOK_FAILED_SENTENCE}</p>
        <button
          type="button"
          className="min-h-11 rounded-md border border-border px-3 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring"
          onClick={this.props.onRetry}
        >
          Retry
        </button>
      </section>
    );
  }
}

export function LazyKeeperbookView() {
  const [attempt, setAttempt] = useState(0);
  const View = keeperbook;
  return (
    <KeeperbookBoundary key={attempt} view={View} onRetry={() => setAttempt((n) => n + 1)}>
      <Suspense
        fallback={
          <section
            aria-busy="true"
            aria-label="Keeperbook"
            className="flex min-w-0 flex-1 items-center justify-center p-4 text-muted-foreground text-sm"
          >
            {KEEPERBOOK_LOADING_SENTENCE}
          </section>
        }
      >
        <View />
      </Suspense>
    </KeeperbookBoundary>
  );
}
