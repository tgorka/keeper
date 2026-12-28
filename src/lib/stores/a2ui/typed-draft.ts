/**
 * A panel's `/draft` as leaves, which Rust keeps and `typed.ts` compares (A2UI/AD-18), and back as the
 * tree the renderer draws: `{form: {a: "x"}}` is the leaf `/draft/form/a`. Pure functions.
 *
 * A pointer covers another when it is the same or stands above it. Both are RFC 6901 with their
 * escapes, so that is a matter of their text alone.
 */
import {
  below,
  type Components,
  type DraftContainer,
  type DraftShape,
  draftBindings,
  draftSegments,
  isContainer,
  ROOT,
  setLeaf,
  shaped,
  withMixed,
} from "@/lib/stores/a2ui/draft-shape";
import {
  formatPointer,
  getAt,
  hasForbiddenSegment,
  isRecord,
  parsePointer,
} from "@/lib/stores/a2ui-pointer";

/** Values by their `/draft/…` pointer; none of them holds others. */
export type Leaves = Map<string, unknown>;

const SECRET_TYPES: ReadonlySet<string> = new Set(["password", "secret", "obscured"]);

/** What a field holds that nobody filled, or that somebody emptied. */
export function isEmptyLeaf(value: unknown): boolean {
  return (
    value === undefined ||
    value === null ||
    value === "" ||
    (typeof value === "number" && !Number.isFinite(value))
  );
}

export function covers(above: string, pointer: string): boolean {
  return pointer === above || pointer.startsWith(`${above}/`);
}

export function overlaps(a: string, b: string): boolean {
  return covers(a, b) || covers(b, a);
}

/** Whether a component's field is secret, as Rust's `validate::is_secret_component` decides it. */
export function isSecretA2uiComponent(component: Record<string, unknown>): boolean {
  const name = typeof component.component === "string" ? component.component.toLowerCase() : "";
  return (
    component.secret === true ||
    ["inputType", "type", "variant"].some((key) => {
      const value = component[key];
      return typeof value === "string" && SECRET_TYPES.has(value.toLowerCase());
    }) ||
    name.includes("password") ||
    name.includes("secret")
  );
}

/** The pointers under `/draft` that a secret field is bound to. */
export function secretDraftPathsOf(components: Components): ReadonlySet<string> {
  return new Set(draftBindings(components.filter(isSecretA2uiComponent)).map(formatPointer));
}

export function isSecretLeaf(pointer: string, secrets: ReadonlySet<string>): boolean {
  return [...secrets].some((secret) => covers(secret, pointer));
}

/** The leaves of `value`, which stands at `at`; an emptied field is one, a hole in a list is none. */
export function leavesOf(value: unknown, at = ROOT, leaves: Leaves = new Map()): Leaves {
  if (isContainer(value)) {
    for (const [key, child] of Object.entries(value)) {
      const hole = Array.isArray(value) && (child === undefined || child === null);
      if (!hole && !hasForbiddenSegment([key])) {
        leavesOf(child, below(at, key), leaves);
      }
    }
  } else if (at !== ROOT) {
    leaves.set(at, value);
  }
  return leaves;
}

/** The tree of `leaves`. One that stands under another's plain value is left out, and not logged. */
export function treeOf(leaves: Leaves, shape: DraftShape): DraftContainer | undefined {
  let tree: unknown;
  for (const [pointer, value] of leaves) {
    try {
      tree = setLeaf(tree, (parsePointer(pointer) ?? []).slice(1), value, shape);
    } catch {
      // Two texts that cannot both stand: the first one does.
    }
  }
  tree = shaped(tree, shape);
  return isContainer(tree) && Object.keys(tree).length > 0 ? tree : undefined;
}

export function sameLeaves(a: Leaves, b: Leaves): boolean {
  return (
    a.size === b.size &&
    [...a].every(
      ([pointer, value]) =>
        b.has(pointer) && JSON.stringify(b.get(pointer)) === JSON.stringify(value),
    )
  );
}

/** What Rust answered as typed, as leaves: nothing secret, nothing empty, nothing beside `/draft`. */
export function typedLeaves(typed: unknown, secrets: ReadonlySet<string>): Leaves {
  const leaves: Leaves = new Map();
  for (const [pointer, value] of Object.entries(isRecord(typed) ? typed : {})) {
    const segments = draftSegments(pointer);
    if (segments !== null && segments.length > 1) {
      leavesOf(value, formatPointer(segments), leaves);
    }
  }
  for (const [pointer, value] of leaves) {
    if (isEmptyLeaf(value) || isSecretLeaf(pointer, secrets)) {
      leaves.delete(pointer);
    }
  }
  return leaves;
}

/** What `a2ui.typed_keep` takes of a draft: its filled leaves, without the secret ones. */
export function draftToTyped(
  draft: unknown,
  secrets: ReadonlySet<string>,
): Record<string, unknown> {
  return Object.fromEntries(
    [...leavesOf(draft)].filter(
      ([pointer, value]) => !isEmptyLeaf(value) && !isSecretLeaf(pointer, secrets),
    ),
  );
}

/** The draft of what `a2ui.typed_get` answered; `undefined` where nothing of it may be shown. */
export function typedToDraft(
  typed: Record<string, unknown>,
  secrets: ReadonlySet<string>,
  mixed?: ReadonlySet<string>,
  kinds?: DraftShape,
): DraftContainer | undefined {
  return treeOf(typedLeaves(typed, secrets), withMixed(mixed, kinds));
}

/**
 * Which of `leaves` a click sends: those its event's context is bound to, where `context` holds them
 * as they are. `null` where that context names nothing under `/draft`. A `@call` sends its result and
 * not the text, and a `userMessage` is not the event's context: neither sends anything.
 */
export function sentLeaves(
  components: Components,
  click: { sourceComponentId: string; event: string; context: unknown },
  leaves: Leaves,
): Set<string> | null {
  const action = components.find((component) => component.id === click.sourceComponentId)?.action;
  const event = isRecord(action) ? action.event : undefined;
  if (!isRecord(event) || event.name !== click.event || draftBindings(event.context).length === 0) {
    return null;
  }
  const sent = new Set<string>();
  const walk = (spec: unknown, value: unknown) => {
    const bound = isRecord(spec) ? draftSegments(spec["@path"]) : null;
    if (bound !== null) {
      const above = formatPointer(bound);
      for (const [pointer, leaf] of leaves) {
        const inside = covers(above, pointer) ? parsePointer(pointer.slice(above.length)) : null;
        if (inside !== null && JSON.stringify(getAt(value, inside)) === JSON.stringify(leaf)) {
          sent.add(pointer);
        }
      }
    } else if (isContainer(spec) && isContainer(value) && !("@call" in spec)) {
      for (const [key, child] of Object.entries(spec)) {
        walk(child, getAt(value, [key]));
      }
    }
  };
  walk(event.context, click.context);
  return sent;
}
