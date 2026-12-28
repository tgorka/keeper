/**
 * The journey's agent slots (RJ/AD-7, E03-REQ-07, E03-REQ-08): where an agent's A2UI surface that
 * asks for `graph/journey-finder-agent/v1` or `graph/journey-inspector-agent/v1` is drawn, inside
 * keeper's chrome, never on the map or the breadcrumb.
 *
 * - Native window only: {@link AgentSlot} renders nothing unless the shell registry lists the `a2ui`
 *   panel kind (macOS and Linux with an open store); the browser door reaches no `a2ui.*`.
 * - At most one surface at a time: by default the last of the mirror's surfaces naming the slot to
 *   arrive in the mirror (after a restart the opening arrives in surface-id order), or the one the
 *   person picks when several do.
 * - keeper's chrome (A2UI/AD-13): the surface's title, the "Agent surface" badge and a collapse toggle,
 *   and under them the bar every host of a panel has (`A2uiSurfaceHost`): Save state, Saved states and
 *   Dismiss (the person's dismissal, `dismissA2uiSurface`). Folding the panel folds the slot.
 * - A saved state restored beside from here has no slot of its own, and the river shows no panel strip:
 *   it is shown in this slot, one more in its picker (`heldBeside`).
 * - The surface is drawn through `A2uiLazySurface`, the renderer's one lazy door, under a
 *   {@link NodeRefContext} whose resolver the journey builds (`nodeRefResolver` of
 *   `src/components/a2ui/node-ref-resolver.ts`, on the journey's server, with its focus). Any
 *   failure is one `null`, rendered "Not available" alike (E03-REQ-04, INV-12).
 */
import { ChevronDown, ChevronRight } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import { useStore } from "zustand";
import { A2UI_SOURCE_BADGE } from "@/components/a2ui/a2ui-panel";
import { A2uiLazySurface, A2uiOriginLine } from "@/components/a2ui/lazy-surface";
import { NodeRefContext, type NodeRefResolver } from "@/components/a2ui/node-ref-context";
import { A2UI_DISMISS_LABEL, A2uiSurfaceHost } from "@/components/a2ui/surface-host";
import { Badge } from "@/components/ui/badge";
import { a2uiApp, heldBeside } from "@/lib/stores/a2ui-app";
import type { A2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import { A2UI_PANEL_KIND } from "@/lib/stores/a2ui-transport";
import { panelKindOf, useShellRegistry } from "@/lib/stores/shell-registry";

/** What the picker between several surfaces of one slot is called. */
export const AGENT_SLOT_PICKER_LABEL = "Agent surface to show";

/** A surface's name in keeper's chrome: its title, else its id. */
function nameOf(entry: A2uiSurfaceEntry): string {
  return entry.title === null || entry.title === "" ? entry.surfaceId : entry.title;
}

/**
 * The surfaces naming `slot` and those the person restored beside one of them here, in the order they
 * arrived in the mirror (after a restart, the opening's order: surface id), so the last is the last to
 * arrive.
 */
function surfacesIn(
  surfaces: Readonly<Record<string, A2uiSurfaceEntry>>,
  slot: string,
  beside: Readonly<Record<string, string>>,
) {
  return Object.values(surfaces).filter(
    (entry) => entry.slot === slot || beside[entry.surfaceId] === slot,
  );
}

function SlotSurfaces({ slot, resolver }: { slot: string; resolver: NodeRefResolver }) {
  const mirror = a2uiApp();
  const all = useStore(mirror.store, (state) => state.surfaces);
  const beside = useStore(heldBeside, (state) => state.slots);
  const surfaces = useMemo(() => surfacesIn(all, slot, beside), [all, slot, beside]);
  const [chosen, setChosen] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState(false);
  const bodyId = useId();
  const pickerId = useId();
  // One restored from here is what the person asked to see.
  const restored =
    Object.keys(beside)
      .filter((id) => beside[id] === slot)
      .pop() ?? null;
  useEffect(() => {
    if (restored !== null) setChosen(restored);
  }, [restored]);
  const shown =
    surfaces.find((entry) => entry.surfaceId === chosen) ?? surfaces[surfaces.length - 1] ?? null;
  if (shown === null) {
    return null;
  }
  const name = nameOf(shown);
  return (
    <section className="journey-agent-surface" data-agent-surface={shown.surfaceId}>
      <header className="journey-agent-header">
        <button
          type="button"
          className="journey-agent-toggle"
          aria-expanded={!collapsed}
          aria-controls={bodyId}
          aria-label={collapsed ? `Expand ${name}` : `Collapse ${name}`}
          onClick={() => setCollapsed((was) => !was)}
        >
          {collapsed ? (
            <ChevronRight className="size-3.5" aria-hidden />
          ) : (
            <ChevronDown className="size-3.5" aria-hidden />
          )}
        </button>
        <h3 className="journey-agent-title" title={name}>
          {name}
        </h3>
        <Badge variant="outline" className="shrink-0">
          {A2UI_SOURCE_BADGE}
        </Badge>
      </header>
      <A2uiOriginLine key={shown.surfaceId} surfaceId={shown.surfaceId} />
      {surfaces.length > 1 && (
        <div className="journey-agent-picker">
          <label htmlFor={pickerId} className="sr-only">
            {AGENT_SLOT_PICKER_LABEL}
          </label>
          <select
            id={pickerId}
            value={shown.surfaceId}
            onChange={(event) => setChosen(event.target.value)}
          >
            {surfaces.map((entry) => (
              <option key={entry.surfaceId} value={entry.surfaceId}>
                {nameOf(entry)}
              </option>
            ))}
          </select>
        </div>
      )}
      <div id={bodyId} className="journey-agent-body" hidden={collapsed}>
        {!collapsed && (
          <NodeRefContext.Provider value={resolver}>
            <A2uiSurfaceHost
              // Another surface is another panel: no open pane and no Dismiss carries over.
              key={shown.surfaceId}
              surfaceId={shown.surfaceId}
              name={name}
              layout="slot"
              dismissName={`${A2UI_DISMISS_LABEL} ${name}`}
            >
              <A2uiLazySurface mirror={mirror} surfaceId={shown.surfaceId} />
            </A2uiSurfaceHost>
          </NodeRefContext.Provider>
        )}
      </div>
    </section>
  );
}

/**
 * One journey slot: the surface an agent drew for it, in keeper's chrome, or nothing. Rendered
 * only in the native window, where the registry lists the `a2ui` kind.
 */
export function AgentSlot({ slot, resolver }: { slot: string; resolver: NodeRefResolver }) {
  const native = useShellRegistry(
    (state) => panelKindOf(state.registry, A2UI_PANEL_KIND) !== undefined,
  );
  return native ? <SlotSurfaces slot={slot} resolver={resolver} /> : null;
}
