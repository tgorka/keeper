/**
 * What a tablet held sideways has over the map's corner, where the phone shell draws no bar of its own (the owner's
 * yes of 2026-12-25): the way to the menu, and a new page in Keeperbook. The map stays read only (D-116): the page
 * is made and written in Keeperbook.
 */
import { Loader2, Menu, SquarePen } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { MapCornerProps } from "@/components/graph-journey/shell-port";
import { keeperbookShelf } from "@/components/keeperbook/shelf-host";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { logFailure } from "@/lib/failure";
import { newInKeeperbook } from "@/lib/keeperbook/open-in-keeperbook";
import { ShelfFailure } from "@/lib/keeperbook/shelf";
import { phoneSurfaceFor } from "@/lib/phone-surfaces";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";

const NOT_MADE = "keeper could not make a page.";

/** Whether the person may write in some drive here; asked again as they go to another folder. */
function useMayWrite(asked: boolean, where: string): boolean {
  const [may, setMay] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another folder asks again.
  useEffect(() => {
    if (!asked) return;
    let live = true;
    keeperbookShelf()
      .drives()
      .then((drives) => {
        if (live) setMay(drives.length > 0);
      }, logFailure("journey.mayWrite"));
    return () => {
      live = false;
    };
  }, [asked, where]);
  return asked && may;
}

export default function MapCorner({ at, onRefuse }: MapCornerProps) {
  const wide = useShellLayout().split;
  const shown = useCapabilitiesStore((s) => phoneSurfaceFor("keeperbook", s.capabilities) !== null);
  const mayWrite = useMayWrite(wide && shown, at.map(({ node }) => node).join());
  const [making, setMaking] = useState(false);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  if (!wide) return null;
  const make = async () => {
    if (making) return;
    setMaking(true);
    try {
      await newInKeeperbook(at, keeperbookShelf(), () => here.current);
    } catch (error: unknown) {
      logFailure("journey.newPage")(error);
      if (here.current) onRefuse(error instanceof ShelfFailure ? error.message : NOT_MADE);
    } finally {
      if (here.current) setMaking(false);
    }
  };
  return (
    <div className="journey-corner">
      <button
        type="button"
        aria-label="Open the menu"
        onClick={() => leadingDrawerStore.getState().open()}
      >
        <Menu className="size-5" aria-hidden />
      </button>
      {mayWrite && (
        <button type="button" aria-busy={making} onClick={() => void make()}>
          {making ? (
            <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />
          ) : (
            <SquarePen className="size-4" aria-hidden />
          )}
          New Keeperbook page
        </button>
      )}
    </div>
  );
}
