/**
 * The A2UI renderer, driven by a stand-in agent with no Rust (E03.1a).
 *
 * Open via `bun run dev` at `http://localhost:1420/dev/probe/a2ui.html`. The page wires what the
 * shell will (story 3.1b): an A2UI mirror over a transport, and the lazy surface under
 * `<StrictMode>`. The transport here is the in-memory fake, and the buttons on the left play the
 * agent: patch `/state`, lose a revision, replace the definition, answer held actions.
 */
import { StrictMode, useState, useSyncExternalStore } from "react";
import ReactDOM from "react-dom/client";
import {
  HOSTILE_IMAGE_COMPONENTS,
  HOSTILE_LABEL_SPOOF_COMPONENTS,
  HOSTILE_OPEN_URL_COMPONENTS,
  TRIAGE_COMPONENTS,
  TRIAGE_STATE,
  TRIAGE_SURFACE_ID,
  TRIAGE_TITLE,
} from "@/components/a2ui/fixtures";
import { A2uiLazySurface } from "@/components/a2ui/lazy-surface";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { createA2uiMirror, logA2uiPaint, useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import "../../src/index.css";

const fake = createMemoryA2uiTransport({ holdActions: true });
const mirror = createA2uiMirror(fake.transport, { onPaint: logA2uiPaint });
fake.agent.upsert(TRIAGE_SURFACE_ID, {
  title: TRIAGE_TITLE,
  components: TRIAGE_COMPONENTS,
  state: TRIAGE_STATE,
});
mirror.start();

let definitionTurn = 0;

function Probe() {
  const entry = useA2uiSurfaceEntry(mirror, TRIAGE_SURFACE_ID);
  const errors = useSyncExternalStore(
    (onChange) => mirror.store.subscribe(onChange),
    () => mirror.store.getState().errors,
  );
  const [autoAnswer, setAutoAnswer] = useState(false);
  const [hostile, setHostile] = useState(0);
  const patchStatus = () => {
    const revision = fake.agent.peek(TRIAGE_SURFACE_ID)?.revision ?? 0;
    fake.agent.patch(TRIAGE_SURFACE_ID, [
      { path: "/state/status", value: `Agent update (rev ${revision + 1})` },
    ]);
  };
  const hostileId = `hostile_${hostile}`;

  return (
    <main className="mx-auto flex max-w-5xl flex-col gap-4 p-6">
      <header className="flex flex-wrap items-center justify-between gap-3 border-b border-border pb-3">
        <div className="flex flex-col gap-1">
          <h1 className="text-display text-foreground">A2UI renderer probe</h1>
          <p className="text-meta text-muted-foreground">
            Surface <span className="font-mono">{TRIAGE_SURFACE_ID}</span> · revision{" "}
            <span className="font-mono tabular-nums">{entry?.revision ?? "—"}</span> · definition{" "}
            <span className="font-mono tabular-nums">{entry?.definitionRev ?? "—"}</span>
          </p>
        </div>
        {entry?.pendingActionId ? <Badge variant="default">Action pending</Badge> : null}
      </header>

      <section className="flex flex-wrap gap-2" aria-label="Agent controls">
        <Button type="button" size="sm" onClick={patchStatus}>
          Patch status
        </Button>
        <Button type="button" size="sm" variant="secondary" onClick={() => fake.dropNextBatch()}>
          Drop next batch
        </Button>
        <Button
          type="button"
          size="sm"
          variant="secondary"
          onClick={() => {
            definitionTurn += 1;
            fake.agent.upsert(TRIAGE_SURFACE_ID, {
              components: TRIAGE_COMPONENTS.map((component) =>
                component.id === "notice"
                  ? { ...component, title: `Definition ${definitionTurn + 1}` }
                  : component,
              ),
            });
          }}
        >
          New definition
        </Button>
        <Button type="button" size="sm" variant="outline" onClick={() => fake.releaseActions()}>
          Answer held actions ({fake.heldActions()})
        </Button>
        <Button
          type="button"
          size="sm"
          variant={autoAnswer ? "default" : "outline"}
          onClick={() => {
            const next = !autoAnswer;
            setAutoAnswer(next);
            fake.setHoldActions(!next);
            if (next) {
              fake.releaseActions();
            }
          }}
        >
          {autoAnswer ? "Auto-answer: on" : "Auto-answer: off"}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          onClick={() => {
            const next = hostile + 1;
            const kinds = [
              HOSTILE_IMAGE_COMPONENTS,
              HOSTILE_OPEN_URL_COMPONENTS,
              HOSTILE_LABEL_SPOOF_COMPONENTS,
            ];
            fake.agent.upsert(`hostile_${next}`, {
              components: kinds[(next - 1) % kinds.length] ?? HOSTILE_IMAGE_COMPONENTS,
            });
            setHostile(next);
          }}
        >
          Hostile surface
        </Button>
      </section>

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <section aria-label="Agent surface" className="flex flex-col gap-3">
          <h2 className="text-title text-foreground">{entry?.title ?? "Agent surface"}</h2>
          <A2uiLazySurface mirror={mirror} surfaceId={TRIAGE_SURFACE_ID} />
          {hostile > 0 ? <A2uiLazySurface mirror={mirror} surfaceId={hostileId} /> : null}
        </section>
        <section aria-label="Log" className="flex flex-col gap-3">
          <h2 className="text-title text-foreground">Actions</h2>
          <pre className="max-h-72 overflow-auto rounded-md border border-border bg-card p-3 font-mono text-xs text-foreground">
            {JSON.stringify(fake.actions, null, 2)}
          </pre>
          <h2 className="text-title text-foreground">Calls and errors</h2>
          <pre className="max-h-72 overflow-auto rounded-md border border-border bg-card p-3 font-mono text-xs text-foreground">
            {JSON.stringify({ calls: fake.calls, errors }, null, 2)}
          </pre>
        </section>
      </div>
    </main>
  );
}

const root = document.getElementById("root");
if (root) {
  ReactDOM.createRoot(root).render(
    <StrictMode>
      <Probe />
    </StrictMode>,
  );
}
