import type { ToolState } from "@/lib/keeperbook/tools";
import { PanelItem } from "./chrome-popover";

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
