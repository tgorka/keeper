/**
 * keeper's toasts. Beside the companion's client they stand in the sidebar's column: one over the client
 * would hide it, and with it whatever the person is writing there (AA/AD-5). Folded, the column has no
 * room for one, and the view gives up a band under the client while there is a toast
 * (`companion-view.tsx`); the client keeps the focus.
 */
import { type CSSProperties, useLayoutEffect } from "react";
import { useSonner } from "sonner";
import { Toaster } from "@/components/ui/sonner";
import { useListFolded } from "@/hooks/use-companion-inside";
import { COMPANION_VIEW, useOpensHere } from "@/lib/stores/companion-inside";
import { newestToastStore } from "@/lib/stores/newest-toast";
import { usePrimaryView } from "@/lib/stores/primary-view";
import { useSideMenu } from "@/lib/stores/side-menu";

/** The agents' sidebar, open (design.md, state 2); its toasts are drawn to it. */
export const AGENTS_SIDEBAR_PX = 288;
const INSET_PX = 12;
/** keeper's own rail stands before it (`FOLD_STRIP.widthPx`), where the side menu is shown. */
const RAIL_PX = 48;
/** Under the client there is the width of the window, and height is what the client gives up. */
const FOLDED_PX = 480;

/** What unfolds the toasts and goes to them. Sonner's own, Alt T, begins a conversation in the companion. */
const HOTKEY = ["altKey", "shiftKey", "KeyT"];

export function AppToaster() {
  const beside = usePrimaryView() === COMPANION_VIEW;
  const here = useOpensHere();
  const { folded } = useListFolded();
  const railed = useSideMenu((s) => s.stands);
  const { toasts } = useSonner();
  const newest = toasts[0]?.id ?? null;
  useLayoutEffect(() => newestToastStore.setState({ id: newest }), [newest]);
  if (!beside || !here) return <Toaster hotkey={HOTKEY} />;
  return (
    <Toaster
      hotkey={HOTKEY}
      position="bottom-left"
      visibleToasts={1}
      offset={{ left: (railed ? RAIL_PX : 0) + INSET_PX, bottom: INSET_PX }}
      // The toaster's own colours again: a `style` of the caller's takes the place of its own.
      style={
        {
          "--normal-bg": "var(--popover)",
          "--normal-text": "var(--popover-foreground)",
          "--normal-border": "var(--border)",
          "--border-radius": "var(--radius)",
          "--width": `${folded ? FOLDED_PX : AGENTS_SIDEBAR_PX - 2 * INSET_PX}px`,
        } as CSSProperties
      }
    />
  );
}
