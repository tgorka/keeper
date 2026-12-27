/**
 * The slot T3's client stands in: opaque and empty while the client is there, for nothing of keeper's is
 * drawn over a native view; else a sentence and one thing to do. The whole window and the map's stone
 * (`stone-face.tsx`) host it, one at a time; what it says does not depend on which.
 */
import { Loader2, Unplug } from "lucide-react";
import { type Ref, useCallback, useEffect, useImperativeHandle, useRef } from "react";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import { companionInsideFocus } from "@/lib/ipc/companion-inside";
import { companionStore, lookAtCompanion, useCompanion } from "@/lib/stores/companion";
import {
  bringBack,
  companionInsideStore,
  entered,
  inView,
  onceReleased,
  openCompanion,
  showCompanion,
  standsNow,
  useCompanionInside,
} from "@/lib/stores/companion-inside";
import { toCompanionSettings } from "./settings-door";
import { type Least, useCompanionSlot } from "./slot";
import { type SlotAct, type SlotSays, slotSays, TOO_SMALL } from "./slot-says";

const toClient = () => void companionInsideFocus().catch(logFailure("companion.inside.focus"));

/** A press or a key that is meant for keeper: the focus is not taken away from it afterwards. */
function useOwnFocus(): void {
  useEffect(() => {
    const own = (event: Event) => {
      if (!(event instanceof KeyboardEvent && event.repeat)) entered();
    };
    window.addEventListener("pointerdown", own, true);
    window.addEventListener("keydown", own, true);
    return () => {
      window.removeEventListener("pointerdown", own, true);
      window.removeEventListener("keydown", own, true);
    };
  }, []);
}

export interface CompanionSlotHandle {
  /** The focus is on what keeper says in it; in the client it is out of this page's sight. */
  holds(): boolean;
  /** Into the client, else to the one thing to do; `false` where there is nothing to go to. */
  enter(): boolean;
}

function act(id: SlotAct): void {
  switch (id) {
    case "settings":
      toCompanionSettings();
      return;
    case "check":
      void lookAtCompanion().then(() => {
        // It asks how T3 Code is and starts nothing; what the person wanted opens once it answers.
        const well = companionStore.getState().status?.connected === true;
        const { vm, last } = companionInsideStore.getState();
        const where = standsNow();
        if (well && vm.state !== "ready") inView(openCompanion(last ?? {}, { where }));
      }, logFailure("companion.look"));
      return;
    case "back":
      inView(bringBack());
      return;
    case "here":
      inView(openCompanion({}, { where: standsNow() }));
      return;
    case "full":
      // For want of room, and no choice: from a map that is wide again the stone is next.
      showCompanion();
  }
}

function Says({ says }: { says: SlotSays }) {
  const { title, why, act: one, waits } = says;
  return (
    <div className="flex max-w-sm flex-col items-center gap-3 text-center" role="status">
      {waits ? (
        <Loader2
          aria-hidden="true"
          className="size-6 text-muted-foreground motion-safe:animate-spin"
        />
      ) : (
        <Unplug aria-hidden="true" className="size-7 text-held" />
      )}
      <h2 className="font-heading text-display">{title}</h2>
      {why !== null && (
        <p className="text-muted-foreground text-sm [overflow-wrap:anywhere] [unicode-bidi:plaintext]">
          {why}
        </p>
      )}
      {one !== null && (
        <Button type="button" className="mt-1" onClick={() => act(one.id)}>
          {one.label}
        </Button>
      )}
    </div>
  );
}

export interface CompanionSlotProps {
  ref?: Ref<CompanionSlotHandle>;
  /** Only the whole window brings the companion back by itself; the stone stands for one that is there. */
  brings?: boolean;
  /** Something of the host's own stands where the client does. */
  taken?: boolean;
  /** In less than this it is not shown, and says so. */
  least?: Least;
}

export function CompanionSlot({ ref, brings = true, taken = false, least }: CompanionSlotProps) {
  const slot = useRef<HTMLElement>(null);
  const vm = useCompanionInside((s) => s.vm);
  const opening = useCompanionInside((s) => s.opening);
  const refusal = useCompanionInside((s) => s.refusal);
  const window = useCompanionInside((s) => s.window);
  const enters = useCompanionInside((s) => s.enters);
  const on = useCompanion((s) => s.on);
  const status = useCompanion((s) => s.status);
  const said = slotSays({ vm, opening, refusal, window }, { on, status });
  const { shown, small } = useCompanionSlot(slot, said === null && !taken, least);
  // Why there is none at all comes before why it is not seen.
  const says = said ?? (small ? TOO_SMALL : null);
  useOwnFocus();
  useImperativeHandle(
    ref,
    () => ({
      holds: () => slot.current?.contains(document.activeElement) === true,
      enter() {
        if (shown) {
          onceReleased(toClient);
          return true;
        }
        // Under the list, or with nothing to do, there is nothing to go to.
        const button = says === null ? null : slot.current?.querySelector<HTMLElement>("button");
        button?.focus();
        return button != null;
      },
    }),
    [shown, says],
  );

  // The press named a conversation, so the person writes in it next: once it is there to write in.
  useEffect(() => {
    if (!enters || !shown || opening !== null) return;
    onceReleased(() => {
      if (!companionInsideStore.getState().enters) return;
      entered();
      toClient();
    });
  }, [enters, shown, opening]);

  // Come here without a conversation (a view restored, a page loaded again): it stands as it was.
  const asked = useRef(false);
  const idle = vm.state === "none" && opening === null && refusal === null && !window;
  const well = on === true && status?.connected === true;
  const ask = useCallback(() => inView(openCompanion()), []);
  useEffect(() => {
    if (!brings || !idle || !well || asked.current) return;
    asked.current = true;
    ask();
  }, [brings, idle, well, ask]);

  return (
    <section
      ref={slot}
      aria-label="Conversation in T3 Code"
      data-slot="companion-inside"
      className="flex min-w-0 flex-1 items-center justify-center overflow-hidden bg-background p-6"
    >
      {says !== null && <Says says={says} />}
    </section>
  );
}
