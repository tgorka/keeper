/**
 * `WebApp`: keeper's chrome in the keeper web extension's page (KD/AD-6), without agent surfaces.
 *
 * - A header: "keeper web", keeper's version (`app.version`) and where the connection stands —
 *   "Connecting…", "Reconnecting…", and keeper's own sentence for a `close` or a refusal
 *   (`web_off`, `wire_off`, …).
 * - A nav of the views that run in the browser ({@link webViews}): the bundled registry's
 *   `web: true` views whose module `app.modules` says is ready and whose component is bound.
 * - The selected view, inside its own error boundary.
 * - Notes: no web view yet; agent panels open in keeper's window; the page was built for another
 *   keeper version (its catalogue digest is not keeper's).
 *
 * It reads keeper only through `client` (INV-4) and re-reads `app.version` and `app.modules` after
 * every connection, so a keeper that restarted is read again. It holds nothing of record (INV-9),
 * and draws no agent panel (INV-5): the a2ui renderer is not part of this page.
 */
import {
  Component,
  type ComponentType,
  type ErrorInfo,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { iconFor } from "@/lib/contributions/icons";
import type { CoreClient, CoreError } from "@/lib/core/client";
import { isCoreError } from "@/lib/core/error";
import type { ModulesVm, VersionVm } from "@/lib/core/gen/operations";
import { AGENT_PANELS_SENTENCE } from "@/lib/core/native-transport";
import { logFailure } from "@/lib/failure";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import { cn } from "@/lib/utils";
import type { Connection } from "./connection";
import { parseModules, parseVersion, showsAgentPanels, webViews } from "./registry";

export const NO_WEB_VIEW_SENTENCE = "No view runs in the browser in this keeper yet.";
export const OTHER_VERSION_SENTENCE =
  "This page was built for another keeper version: some views may not work until both match.";
export const VIEW_FAILED_SENTENCE = "This view could not be drawn.";

export interface WebAppProps {
  /** The document's Core API client (`coreClient()`, the native one). */
  client: CoreClient;
  connection: Connection;
  registry: ShellRegistryVm;
  /** Web view component id → its view (`WEB_VIEWS`). */
  views: Readonly<Record<string, ComponentType>>;
  /** Per-module catalogue digests this page was built with (`CATALOGUE_MODULE_DIGESTS`). */
  moduleDigests: Readonly<Record<string, string>>;
  /** The keeper version this page was built from (`package.json`'s). */
  version: string;
}

/** What keeper answered last, on the current connection. */
interface Facts {
  version: VersionVm | null;
  modules: ModulesVm;
  /** `app.version`'s refusal (`web_off`, …), shown in keeper's words. */
  versionRefusal: CoreError | null;
  /** `app.modules`' refusal, or the page's word for an answer it could not read. */
  modulesRefusal: CoreError | null;
}

const NO_FACTS: Facts = {
  version: null,
  modules: { modules: [] },
  versionRefusal: null,
  modulesRefusal: null,
};

/** An answer of keeper's the page could not read: shown, never thrown. */
function unreadable(operation: string): CoreError {
  return {
    code: "INTERNAL",
    reason: "unreadable_answer",
    message: `keeper's answer to ${operation} could not be read`,
    retryable: false,
  };
}

/** A disconnect is the state line's to say, not a refusal. */
function refusalOf(error: unknown): CoreError | null {
  if (!isCoreError(error)) {
    return null;
  }
  return error.code === "UNAVAILABLE" && error.reason === "disconnected" ? null : error;
}

class ViewBoundary extends Component<{ view: string; children: ReactNode }, { failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error, _info: ErrorInfo): void {
    logFailure("web.view")(error);
  }

  override componentDidUpdate(previous: { view: string }): void {
    if (this.state.failed && previous.view !== this.props.view) {
      this.setState({ failed: false });
    }
  }

  override render(): ReactNode {
    if (this.state.failed) {
      return (
        <p role="alert" className="p-4 text-destructive text-sm">
          {VIEW_FAILED_SENTENCE}
        </p>
      );
    }
    return this.props.children;
  }
}

/**
 * Whether any module mounted by this web page has a different catalogue digest on keeper than the
 * one this page was built with. An older daemon that omits `module_digests` (or sends an empty map)
 * returns `false` so the version string alone governs compatibility without false alarms.
 */
function mountedModuleDigestsDiffer(
  expected: Readonly<Record<string, string>>,
  remote: Readonly<Record<string, string>> | undefined,
  mountedModules: Iterable<string>,
): boolean {
  if (remote === undefined || Object.keys(remote).length === 0) {
    return false;
  }
  for (const mod of mountedModules) {
    const ours = expected[mod];
    if (ours !== undefined && remote[mod] !== ours) {
      return true;
    }
  }
  return false;
}

export function WebApp({
  client,
  connection,
  registry,
  views,
  moduleDigests,
  version,
}: WebAppProps) {
  const state = useSyncExternalStore(connection.subscribe, connection.state);
  const [facts, setFacts] = useState<Facts>(NO_FACTS);
  const [selected, setSelected] = useState<string | null>(null);
  const generation = useRef(0);
  const reading = useRef(false);

  const read = useCallback(() => {
    generation.current += 1;
    const mine = generation.current;
    reading.current = true;
    const settle = (next: (facts: Facts) => Facts) => {
      if (generation.current === mine) {
        setFacts(next);
      }
    };
    const versionRead = client.call("app.version", {}).then(
      (answer) => {
        const parsed = parseVersion(answer);
        settle((facts) => ({
          ...facts,
          version: parsed,
          versionRefusal: parsed === null ? unreadable("app.version") : null,
        }));
      },
      (error: unknown) =>
        settle((facts) => ({ ...facts, version: null, versionRefusal: refusalOf(error) })),
    );
    const modulesRead = client.call("app.modules", {}).then(
      (answer) => {
        const parsed = parseModules(answer);
        settle((facts) => ({
          ...facts,
          modules: parsed ?? NO_FACTS.modules,
          modulesRefusal: parsed === null ? unreadable("app.modules") : null,
        }));
      },
      (error: unknown) =>
        settle((facts) => ({
          ...facts,
          modules: NO_FACTS.modules,
          modulesRefusal: refusalOf(error),
        })),
    );
    void Promise.all([versionRead, modulesRead]).then(() => {
      if (generation.current === mine) {
        reading.current = false;
      }
    });
  }, [client]);

  // The first read opens the port; every later `hello` (a new connection) reads again, unless the
  // reads that opened it are still on their way through it.
  const { status, hello } = state;
  useEffect(() => {
    if (status === "idle" || (status === "connected" && hello !== null && !reading.current)) {
      read();
    }
    if (status === "reconnecting") {
      reading.current = false;
    }
  }, [status, hello, read]);

  const listed = webViews(registry, facts.modules, views);
  const current = listed.find((view) => view.id === selected) ?? listed[0] ?? null;
  const CurrentView = current?.component == null ? null : views[current.component];
  const connected = state.status === "connected";
  const refusal = facts.versionRefusal ?? facts.modulesRefusal;
  const sentence = state.error?.message ?? (connected ? refusal?.message : undefined);
  const mountedModules = new Set(["app", ...listed.map((view) => view.module)]);
  const otherVersion =
    facts.version !== null &&
    (facts.version.version !== version ||
      mountedModuleDigestsDiffer(moduleDigests, facts.version.module_digests, mountedModules));

  return (
    <div className="flex h-screen min-h-0 flex-col bg-background text-foreground">
      <header className="flex items-baseline gap-3 border-border border-b px-4 py-2">
        <h1 className="font-heading text-title">keeper web</h1>
        <span className="text-muted-foreground text-sm" data-testid="web-state">
          {state.status === "reconnecting"
            ? "Reconnecting…"
            : !connected
              ? "Connecting…"
              : facts.version === null
                ? ""
                : `keeper ${facts.version.version}`}
        </span>
        {sentence === undefined ? null : (
          <span role="status" className="text-destructive text-sm">
            {sentence}
          </span>
        )}
      </header>
      {connected && otherVersion ? (
        <p className="border-border border-b px-4 py-1 text-muted-foreground text-xs">
          {OTHER_VERSION_SENTENCE}
        </p>
      ) : null}
      <div className="flex min-h-0 min-w-0 flex-1">
        <nav
          aria-label="Views"
          className="flex w-56 shrink-0 flex-col gap-1 border-border border-r p-2 last:border-r-0"
        >
          {listed.map((view) => {
            const Icon = iconFor(view.icon);
            return (
              <button
                key={view.id}
                type="button"
                aria-current={view.id === current?.id ? "page" : undefined}
                onClick={() => setSelected(view.id)}
                className={cn(
                  "flex items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-accent",
                  view.id === current?.id && "bg-accent",
                )}
              >
                <Icon aria-hidden className="size-4" />
                {view.title}
              </button>
            );
          })}
          {listed.length === 0 ? (
            <p className="px-2 py-1.5 text-muted-foreground text-sm">{NO_WEB_VIEW_SENTENCE}</p>
          ) : null}
          {showsAgentPanels(registry) ? (
            <p className="mt-auto px-2 py-1.5 text-muted-foreground text-xs">
              {AGENT_PANELS_SENTENCE}
            </p>
          ) : null}
        </nav>
        <main className="flex min-w-0 flex-1 flex-col">
          {current !== null && CurrentView !== null && CurrentView !== undefined ? (
            <ViewBoundary view={current.id}>
              <CurrentView />
            </ViewBoundary>
          ) : null}
        </main>
      </div>
    </div>
  );
}
