/**
 * A place in a host's view that other features fill (story 124.3, MA/AD-9).
 *
 * A slot is a named place — `<host>/<place>/v<n>` — whose content the host
 * does not choose: whoever declares a fill for it in the shell registry
 * appears there, in the order the host's `SlotDecl` lists (fills it does not
 * name after them, by id; Rust composes that order), while its condition
 * holds. The host passes its own binding module's table (component id → the
 * component) and the props the slot's version promises its fills; it imports
 * no filling feature itself.
 *
 * What it deliberately does not do:
 * - **no wrapper element**: the fills are siblings where the slot stands, so a
 *   header's flex row, its gaps and its order are exactly what they were when
 *   the host drew the control itself;
 * - **no error boundary of its own** (A-15): a fill that throws reaches the
 *   app's crash boundary, as any control does, rather than vanishing silently
 *   while the rest of the view stands (DW-E124-12).
 *
 * A fill whose component id this table does not bind renders nothing and is
 * logged once per document: the binding test (`contribution-bindings.test.ts`)
 * is what keeps that from shipping.
 */
import { type ComponentType, type ReactNode, useEffect } from "react";
import { logFailure } from "@/lib/failure";
import type { RegistryFillVm } from "@/lib/ipc/gen/RegistryFillVm";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { presentFills, useShellRegistry } from "@/lib/stores/shell-registry";

/** A host's fills for one slot: component id → what it renders, given the slot's props. */
export type SlotFills<P> = Readonly<Record<string, ComponentType<P>>>;

const reported = new Set<string>();

/** One unbound fill: nothing on screen, one log line per document. */
function UnboundFill({ slot, component }: { slot: string; component: string }) {
  useEffect(() => {
    const key = `${slot}\u0000${component}`;
    if (!reported.has(key)) {
      reported.add(key);
      logFailure("shell.unboundFill")(
        new Error(`no component is bound to the fill "${component}" of the slot "${slot}"`),
      );
    }
  }, [slot, component]);
  return null;
}

export interface SlotProps<P> {
  /** The slot's id, as its `SlotDecl` names it. */
  id: string;
  /** What this version of the slot hands every fill. */
  props: P;
  /** The host's binding module's table for this slot. */
  fills: SlotFills<P>;
  /** Optional: which of the present fills stand here. Without it, all of them. */
  only?: (fill: RegistryFillVm) => boolean;
  /**
   * Optional: draw the present fills yourself — a separator only when one is
   * there. Receives the keyed elements in order; an empty array when none is
   * present.
   */
  children?: (fills: ReactNode[]) => ReactNode;
}

/** The present fills of one slot, in host order, as siblings. */
export function Slot<P extends object>({ id, props, fills, only, children }: SlotProps<P>) {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const present = presentFills(registry, capabilities, id);
  const nodes = (only === undefined ? present : present.filter(only)).map((fill) => {
    const Fill = fills[fill.component];
    return Fill === undefined ? (
      <UnboundFill key={fill.id} slot={id} component={fill.component} />
    ) : (
      <Fill key={fill.id} {...props} />
    );
  });
  return children === undefined ? nodes : children(nodes);
}
