/**
 * The pen's settings on a tablet's river map: the panel a page has, over the same choices. It comes with the first press on its
 * button (`map-pen-only.tsx`), so that the map does not wait for it.
 */
import type { MouseEvent, RefObject } from "react";
import { ChromePopover } from "@/components/keeperbook/page/chrome-popover";
import { lookOf, NIGHT, PageLookProvider } from "@/components/keeperbook/page/look";
import { PEN_SETTINGS, PenPanel } from "@/components/keeperbook/page/pen-panel";
import { changePen, changePreferences, usePreferences } from "@/lib/keeperbook/ui/preferences";
import { penNear } from "@/lib/pen-near";
import { setPenOnly } from "@/lib/pen-only";

/** The scenery is dark by day too, and so is what stands over it. */
const LOOK = { ...lookOf(true), style: NIGHT };

/** The hand beside the pen closes nothing. */
const isHand = ({ nativeEvent }: MouseEvent) =>
  (nativeEvent as Partial<PointerEvent>).pointerType !== "pen" && penNear();

export function MapPenSettings({
  account,
  anchor,
  fromStart,
  onClose,
}: {
  readonly account: string | undefined;
  readonly anchor: RefObject<HTMLElement | null>;
  /** The button is at the left of the map: the panel grows to the right. */
  readonly fromStart: boolean;
  onClose(): void;
}) {
  const preferences = usePreferences(account);
  return (
    <PageLookProvider value={LOOK}>
      <ChromePopover
        title={PEN_SETTINGS}
        icon="pen"
        anchor={anchor}
        fromStart={fromStart}
        modal
        staysFor={isHand}
        className="dark"
        onClose={onClose}
      >
        <PenPanel
          preferences={preferences}
          onPen={(pen) => changePreferences({ pen }, account)}
          onEdit={(change) => changePen(preferences.pen, change, account)}
          onPrefer={(change) => changePreferences(change, account)}
          onPenOnly={(on) => setPenOnly(on, account)}
        />
      </ChromePopover>
    </PageLookProvider>
  );
}
