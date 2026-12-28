/**
 * The River view's binding (journey E02 S2; INV-15, RJ/AD-13): a `React.lazy` wrapper outside
 * `src/components/graph-journey/`, so the journey's code and art stay in their own chunk and no
 * initial chunk (`main`, `capture`, `voice`) holds a module of it (`bun run check:journey-chunks`).
 * Unlike the shell's other views it suspends on its first render; the fallback says what is coming.
 *
 * The shell's view slot has no boundary of its own, so one sits here (as `a2ui/lazy-surface.tsx`
 * does for surfaces): a chunk that fails to load, or a map that throws, blanks this view alone with
 * one sentence and Retry, and is logged.
 *
 * A detached journey window (`journey.html`, journey E02 S4) mounts this same wrapper — the same
 * lazy chunk — with the map's props (`RiverViewProps`: its `focus`, `detached`), forwarded as given.
 * The props' type is imported as a type only: no module of the chunk enters this file's graph.
 */
import {
  Component,
  type ComponentType,
  type ErrorInfo,
  type LazyExoticComponent,
  lazy,
  type ReactNode,
  Suspense,
  useEffect,
  useRef,
  useState,
} from "react";
import type { PlacesListProps } from "@/components/graph-journey/places/places-list";
import type { RiverViewProps } from "@/components/graph-journey/river-view";
import { logFailure } from "@/lib/failure";

export interface JourneyRecovery {
  /** Open Settings. */
  onSettings(): void;
  /** Open Settings › Updates & about › Debug mode (device logs). */
  onLogs(): void;
  /** Open Settings › Updates & about. */
  onUpdate(): void;
  /** Quit keeper through the shell's save checks (desktop only; omitted on mobile). */
  onQuit?: () => void;
  /** The list of all places (all-in-river E04-REQ-01), which needs no map: its rows lead to the views. */
  placesList?(): Promise<ComponentType<PlacesListProps>>;
}

export interface JourneyViewProps extends RiverViewProps {
  /**
   * What stands above the loading and failure sentences until the map draws its own: a detached
   * window's breadcrumb (INV-14, every state). Never drawn beside the map.
   */
  crumb?: ReactNode;
  /** The map could not load or threw, and says so in its own place; `false` once it is tried again. */
  onFailed?(failed: boolean): void;
  /**
   * Recovery controls beside Retry when the map fails in the main desktop window (E01-REQ-11).
   * Left unset by detached windows and the web build so this wrapper stays decoupled from shell stores.
   */
  recovery?: JourneyRecovery;
  /** What the main window says under the loading sentence, once that has stood for a while. */
  meanwhile?: ReactNode;
}

/**
 * The lazy view of this generation, at module scope so every mount of the view shares one load.
 * A `lazy` whose import rejected keeps its rejection for good, so a rejection starts the next
 * generation — in the loader itself, so it holds even when no boundary is mounted to catch it (the
 * view left while the chunk was loading). Retry, and coming back, load the chunk again.
 */
function generation(): LazyExoticComponent<ComponentType<RiverViewProps>> {
  const view: LazyExoticComponent<ComponentType<RiverViewProps>> = lazy(() =>
    import("@/components/graph-journey/river-view").catch((error: unknown) => {
      nextGeneration(view);
      throw error;
    }),
  );
  return view;
}

let riverView = generation();

/** After a failure of `view` (its import, or its render), the next mount loads a fresh one. */
function nextGeneration(view: LazyExoticComponent<ComponentType<RiverViewProps>>): void {
  if (view === riverView) riverView = generation();
}

/** What shows while the journey's chunk loads. */
export const JOURNEY_LOADING_SENTENCE = "Opening the river map…";
/** The same while the River itself is on its way, at a start (`app-shell.tsx`): one face from the first moment to the map. */
export const JourneyLoading = ({
  known = true,
  children,
}: {
  /** `false` while it is not known whether it is the River that opens: the sentence's place is kept, and nothing says so. */
  known?: boolean;
  children?: ReactNode;
}) => (
  <section
    aria-busy="true"
    aria-label={known ? "River" : undefined}
    className="flex min-w-0 flex-1 items-center justify-center p-4 text-muted-foreground text-sm"
  >
    <p className="relative">
      {known ? JOURNEY_LOADING_SENTENCE : "\u00a0"}
      {children}
    </p>
  </section>
);
/** What shows when the chunk could not load or the map threw. */
export const JOURNEY_FAILED_SENTENCE = "The river map could not open.";

interface BoundaryProps {
  view: LazyExoticComponent<ComponentType<RiverViewProps>>;
  onRetry(): void;
  onFailed?(failed: boolean): void;
  recovery?: JourneyRecovery;
  crumb?: ReactNode;
  children: ReactNode;
}

const FAILURE_BUTTON_CLASS =
  "rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring";

const NO_PLACES: PlacesListProps["places"] = new Map();

/** `Places` where the map is not: the same list, under the button that opens it. */
function PlacesInstead({ load }: { load: NonNullable<JourneyRecovery["placesList"]> }) {
  const [open, setOpen] = useState(false);
  const [List, setList] = useState<ComponentType<PlacesListProps> | null>(null);
  const [failed, setFailed] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const press = () => {
    setOpen(!open);
    if (open || List !== null) return;
    setFailed(false);
    load().then(
      (came) => setList(() => came),
      (raw: unknown) => {
        logFailure("journey.placesInstead")(raw);
        setOpen(false);
        setFailed(true);
      },
    );
  };
  return (
    <>
      <button
        ref={button}
        type="button"
        className={FAILURE_BUTTON_CLASS}
        aria-expanded={open}
        onClick={press}
      >
        Places
      </button>
      {failed && (
        <p role="alert" className="basis-full text-center">
          The list could not open. Try again.
        </p>
      )}
      {open && List !== null && (
        <div className="mt-2 flex basis-full justify-center">
          <List
            places={NO_PLACES}
            onClose={() => {
              setOpen(false);
              button.current?.focus();
            }}
          />
        </div>
      )}
    </>
  );
}

class JourneyErrorBoundary extends Component<BoundaryProps, { failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error, _info: ErrorInfo): void {
    nextGeneration(this.props.view);
    logFailure("journey.view")(error);
    this.props.onFailed?.(true);
  }

  override render(): ReactNode {
    if (!this.state.failed) return this.props.children;
    const { recovery } = this.props;
    return (
      <>
        {this.props.crumb}
        <section
          aria-label="River"
          className="flex min-w-0 flex-1 flex-col items-center justify-center gap-2 p-4 text-sm"
        >
          <p role="alert">{JOURNEY_FAILED_SENTENCE}</p>
          <div className="flex flex-wrap items-center justify-center gap-2">
            <button type="button" className={FAILURE_BUTTON_CLASS} onClick={this.props.onRetry}>
              Retry
            </button>
            {recovery !== undefined && (
              <>
                <button
                  type="button"
                  className={FAILURE_BUTTON_CLASS}
                  onClick={recovery.onSettings}
                >
                  Settings
                </button>
                <button type="button" className={FAILURE_BUTTON_CLASS} onClick={recovery.onLogs}>
                  Logs
                </button>
                <button type="button" className={FAILURE_BUTTON_CLASS} onClick={recovery.onUpdate}>
                  Update
                </button>
                {recovery.onQuit !== undefined && (
                  <button type="button" className={FAILURE_BUTTON_CLASS} onClick={recovery.onQuit}>
                    Quit
                  </button>
                )}
                {/* The last of them: what it opens stands under all. */}
                {recovery.placesList !== undefined && <PlacesInstead load={recovery.placesList} />}
              </>
            )}
          </div>
        </section>
      </>
    );
  }
}

/** Reports once the lazy River map has resolved and committed without throwing. */
function RiverReady({ onReady }: { onReady?: () => void }) {
  const latest = useRef(onReady);
  latest.current = onReady;
  useEffect(() => {
    latest.current?.();
  }, []);
  return null;
}

export function JourneyView({ crumb, onFailed, recovery, meanwhile, ...props }: JourneyViewProps) {
  // Retry remounts the boundary, whose render then reads the generation a failure started.
  // Failure clears only once `<View />` actually resolves and commits (`RiverReady`), so an async
  // retry never flickers back to `"there"` before the chunk succeeds.
  const [attempt, setAttempt] = useState(0);
  const View = riverView;
  return (
    <JourneyErrorBoundary
      key={attempt}
      view={View}
      crumb={crumb}
      onFailed={onFailed}
      recovery={recovery}
      onRetry={() => {
        setAttempt((n) => n + 1);
      }}
    >
      <Suspense
        fallback={
          <>
            {crumb}
            <JourneyLoading>{meanwhile}</JourneyLoading>
          </>
        }
      >
        <View {...props} />
        <RiverReady onReady={onFailed ? () => onFailed(false) : undefined} />
      </Suspense>
    </JourneyErrorBoundary>
  );
}
