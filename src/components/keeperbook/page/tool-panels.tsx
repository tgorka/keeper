import type { ToolState } from "@/lib/keeperbook/tools";
import { INKS, type InkName } from "@/lib/keeperbook/types";
import { PEN_WIDTHS } from "@/lib/keeperbook/ui/preferences";
import { ChromeButton } from "./chrome-button";
import { PanelItem, PanelLabel } from "./chrome-popover";
import { pageColor } from "./look";

export const inkTitle = (ink: InkName) => ink[0].toUpperCase() + ink.slice(1);

export function Swatch({ ink, number }: { readonly ink: InkName; readonly number: number }) {
  return (
    <span
      aria-hidden="true"
      data-number={number}
      // Written by the style: the swatch is called by its colour, and a voice says what it sees.
      className="grid size-[18px] shrink-0 place-content-center before:content-[attr(data-number)] rounded-sm text-(--kb-paper) text-meta tracking-normal"
      style={{ backgroundColor: pageColor(ink) }}
    />
  );
}

export interface PenPanelProps {
  readonly slot: number;
  readonly pen: ToolState["pen"];
  readonly shapeHold: boolean;
  onEdit(change: Partial<ToolState["pen"]>): void;
  onShapeHold(on: boolean): void;
}

export function PenPanel({ slot, pen, shapeHold, onEdit, onShapeHold }: PenPanelProps) {
  return (
    <>
      <PanelLabel>Pen {slot + 1}</PanelLabel>
      <div className="grid grid-cols-2 gap-1">
        {INKS.map((ink, i) => (
          <PanelItem
            key={ink}
            label={inkTitle(ink)}
            on={ink === pen.ink}
            onPress={() => onEdit({ ink })}
          >
            <Swatch ink={ink} number={i + 1} />
          </PanelItem>
        ))}
      </div>
      <PanelLabel>Width</PanelLabel>
      <div className="flex flex-wrap">
        {PEN_WIDTHS.map((width) => (
          <ChromeButton
            key={width}
            label={`Width ${width}`}
            pressed={width === pen.width}
            className="font-mono text-xs tabular-nums"
            onClick={() => onEdit({ width })}
          >
            {width}
          </ChromeButton>
        ))}
      </div>
      <PanelItem label="Hold for shapes" on={shapeHold} onPress={() => onShapeHold(!shapeHold)} />
    </>
  );
}

export function MarkerPanel() {
  return <p className="p-2 text-sm">Yellow · 32 units</p>;
}

const ERASERS: readonly { readonly mode: ToolState["eraser"]["mode"]; readonly label: string }[] = [
  { mode: "stroke", label: "Whole strokes" },
  { mode: "part", label: "Part of a stroke" },
  { mode: "mark", label: "Highlights only" },
];

export function EraserPanel({
  mode,
  onMode,
}: {
  readonly mode: ToolState["eraser"]["mode"];
  onMode(mode: ToolState["eraser"]["mode"]): void;
}) {
  return ERASERS.map((one) => (
    <PanelItem
      key={one.mode}
      label={one.label}
      on={one.mode === mode}
      onPress={() => onMode(one.mode)}
    />
  ));
}

export const ROOM_HINT = "Drag down to add rows. Drag up to remove empty rows. Tap to add one row.";

export function RoomPanel({ onRows }: { onRows(rows: number): void }) {
  return (
    <>
      <p className="p-2 text-sm">{ROOM_HINT}</p>
      <PanelItem label="Add row" onPress={() => onRows(1)} />
      <PanelItem label="Remove empty row" onPress={() => onRows(-1)} />
    </>
  );
}
