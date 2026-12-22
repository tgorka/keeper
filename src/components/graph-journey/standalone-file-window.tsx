/**
 * A standalone native OS window for viewing one leaf file (0.14.2 E04-REQ-01..03, INV-14):
 * loaded by `journey.html?link=<keeper://view/journey?focus=…>&mode=file` behind `React.lazy` so
 * zero journey modules enter `journey-main.tsx`'s initial chunk (`check:journey-chunks`).
 */
import "./river.css";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Loader2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { type CoreClient, coreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { journeyOpenWindow } from "@/lib/ipc/client";
import { withoutDriveFolder } from "./atlas";
import { LeafViewer } from "./leaf-viewer";
import { journeyViewLink } from "./new-window";

export interface StandaloneFileWindowProps {
  focus: {
    domain: string;
    server: string | null;
    node: string;
  };
  onTitle(title: string): void;
}

type State =
  | { kind: "loading" }
  | { kind: "failed"; sentence: string }
  | { kind: "ready"; domain: DomainVm; node: GraphRiverNodeVm; path: GraphRiverNodeVm[] };

export default function StandaloneFileWindow({ focus, onTitle }: StandaloneFileWindowProps) {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const [state, setState] = useState<State>({ kind: "loading" });
  const [attempt, setAttempt] = useState(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` is Retry.
  useEffect(() => {
    let live = true;
    setState({ kind: "loading" });

    void (async () => {
      try {
        const listed = await client.call("app.domains", {});
        const matched =
          listed.domains.find(
            (d) =>
              d.domain === focus.domain && (focus.server === null || d.server === focus.server),
          ) ??
          listed.domains.find((d) => d.domain === focus.domain) ??
          null;
        if (!live) return;
        if (matched === null) {
          setState({ kind: "failed", sentence: `${focus.domain} is not on this device.` });
          return;
        }
        const target = { server: matched.server, domain: matched.domain };
        const view = await client.call("graph.view_node", { target, node: focus.node });
        if (!live) return;
        let path: GraphRiverNodeVm[] = [];
        if (view.parent != null) {
          try {
            const parentFrame = await client.call("graph.river", {
              target,
              focus: view.parent.id,
              layout: "journey",
              budget: 4,
              page: 0,
              page_size: 1,
            });
            path = withoutDriveFolder(parentFrame.path);
          } catch {
            path = [view.parent];
          }
        }
        if (!live) return;
        onTitle(view.node.title);
        setState({ kind: "ready", domain: matched, node: view.node, path });
      } catch (error: unknown) {
        if (!live) return;
        logFailure("journey.fileWindow")(error);
        const sentence =
          typeof error === "object" &&
          error !== null &&
          "message" in error &&
          typeof error.message === "string" &&
          error.message.trim() !== ""
            ? error.message
            : "keeper could not open this file window.";
        setState({ kind: "failed", sentence });
      }
    })();

    return () => {
      live = false;
    };
  }, [client, focus.domain, focus.server, focus.node, attempt, onTitle]);

  const onJump = useCallback((crumb: GraphRiverNodeVm) => {
    void journeyOpenWindow(journeyViewLink(crumb.link), crumb.title, "river").catch(
      logFailure("journey.fileWindow.jump"),
    );
  }, []);

  const onKeeperLink = useCallback(
    (link: string) => {
      client
        .call("link.resolve", { link })
        .then((target) => {
          if (target.kind !== "view" || target.view !== "journey") return;
          void journeyOpenWindow(link, target.focus?.node ?? "keeper", "river");
        })
        .catch(logFailure("journey.fileWindow.link"));
    },
    [client],
  );

  if (state.kind === "loading") {
    return (
      <div
        className="flex h-dvh flex-col items-center justify-center gap-3 bg-background text-muted-foreground text-sm"
        aria-busy="true"
        role="status"
      >
        <Loader2 className="size-5 animate-spin" aria-hidden />
        <span>Opening file…</span>
      </div>
    );
  }

  if (state.kind === "failed") {
    return (
      <div
        role="alert"
        className="flex h-dvh flex-col items-center justify-center gap-3 bg-background p-6 text-center text-sm"
      >
        <p>{state.sentence}</p>
        <button
          type="button"
          className="rounded-md border border-border bg-secondary px-3 py-1.5 text-xs hover:bg-secondary/80"
          onClick={() => setAttempt((n) => n + 1)}
        >
          Retry
        </button>
      </div>
    );
  }

  return (
    <LeafViewer
      standalone
      domain={state.domain}
      node={state.node}
      path={state.path}
      onClose={() => {
        void getCurrentWindow()
          .destroy()
          .catch(() => window.close());
      }}
      onJump={onJump}
      onKeeperLink={onKeeperLink}
      onResolvedName={onTitle}
    />
  );
}
