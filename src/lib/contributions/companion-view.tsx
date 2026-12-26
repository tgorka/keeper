/**
 * The companion view's binding: `React.lazy` outside `src/components/agents-inside/`, as
 * `keeperbook-view.tsx` is for its shelf, so its sidebar and its slot are in no first chunk. One that
 * does not load says so, with Retry and the way back to the map.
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
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import { leaveToAtlas } from "@/lib/stores/companion-inside";

type LazyView = LazyExoticComponent<ComponentType>;

/** A `lazy` whose import failed keeps its rejection for good, so a failure starts the next one. */
function generation(): LazyView {
  const view: LazyView = lazy(() =>
    import("@/components/agents-inside/companion-view").catch((error: unknown) => {
      renew(view);
      throw error;
    }),
  );
  return view;
}

let companion = generation();

function renew(view: LazyView): void {
  if (view === companion) companion = generation();
}

export const COMPANION_LOADING_SENTENCE = "Opening the companion…";
export const COMPANION_FAILED_SENTENCE = "The companion could not open.";

const FRAME =
  "flex min-w-0 flex-1 flex-col items-center justify-center gap-3 bg-background p-4 text-sm";

class Boundary extends Component<
  { view: LazyView; onRetry(): void; children: ReactNode },
  { failed: boolean }
> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error): void {
    renew(this.props.view);
    logFailure("companion.inside.view")(error);
  }

  override render(): ReactNode {
    if (!this.state.failed) return this.props.children;
    return (
      <section aria-label="Companion" className={FRAME}>
        <p role="alert">{COMPANION_FAILED_SENTENCE}</p>
        <div className="flex gap-2">
          <Button type="button" onClick={this.props.onRetry}>
            Retry
          </Button>
          <Button type="button" variant="outline" onClick={leaveToAtlas}>
            Back to Atlas
          </Button>
        </div>
      </section>
    );
  }
}

export function LazyCompanionView() {
  const [attempt, setAttempt] = useState(0);
  const View = companion;
  return (
    <Boundary key={attempt} view={View} onRetry={() => setAttempt((n) => n + 1)}>
      <Suspense
        fallback={
          <section aria-busy="true" aria-label="Companion" className={FRAME}>
            {COMPANION_LOADING_SENTENCE}
          </section>
        }
      >
        <View />
      </Suspense>
    </Boundary>
  );
}
