import { Fingerprint, Hand, type LucideIcon, PanelLeftClose, Shapes } from "lucide-react";
import type { ReactNode } from "react";
import type { PenPreset } from "@/lib/keeperbook/tools";
import { INKS, type InkName } from "@/lib/keeperbook/types";
import {
  type PagePreferences,
  PEN_WIDTHS,
  type PreferenceChange,
} from "@/lib/keeperbook/ui/preferences";
import { cn } from "@/lib/utils";
import { ChromeButton } from "./chrome-button";
import { PanelItem, PanelLabel } from "./chrome-popover";
import { Icon } from "./icons";
import { pageColor } from "./look";

export const PEN_SETTINGS = "Pen settings";
export const PEN_ONLY = "Pen only";
/** The mark of what is in hand, or switched on. */
export const TICK =
  "before:absolute before:left-px before:h-[18px] before:w-[3px] before:rounded-[3px] before:bg-primary before:content-['']";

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

const Group = ({ children }: { readonly children: ReactNode }) => (
  <div className="border-border border-t py-1.5 last:pb-0">{children}</div>
);
const Sign = ({ of: Drawing }: { readonly of: LucideIcon }) => (
  <Drawing aria-hidden="true" className="size-5 shrink-0" strokeWidth={1.65} />
);

export interface PenPanelProps {
  readonly preferences: PagePreferences;
  /** Takes one of the three pens; what follows is that pen's. */
  onPen(slot: number): void;
  onEdit(change: Partial<PenPreset>): void;
  onPrefer(change: PreferenceChange): void;
  /** Absent where neither a pen nor a finger was ever seen. */
  readonly onPenOnly?: (on: boolean) => void;
  /** Only an open page has it: it is not kept, and one forgotten on the map would let the hand draw. */
  readonly finger?: { readonly on: boolean; onChange(on: boolean): void };
}

/** The pen's settings, the same on a page and on the river map. Nothing here closes it: one sets several at once. */
export function PenPanel({
  preferences,
  onPen,
  onEdit,
  onPrefer,
  onPenOnly,
  finger,
}: PenPanelProps) {
  const { pens, pen: slot, shapeHold, leftHanded, hideWhileWriting, penOnly } = preferences;
  const pen = pens[slot];
  return (
    <>
      <Group>
        <div className="grid grid-cols-3 gap-1">
          {pens.map((_, i) => (
            <ChromeButton
              // biome-ignore lint/suspicious/noArrayIndexKey: the slot is the pen's identity
              key={i}
              label={`Pen ${i + 1}`}
              pressed={i === slot}
              className={cn("relative", i === slot && TICK)}
              onClick={() => onPen(i)}
            >
              Pen {i + 1}
            </ChromeButton>
          ))}
        </div>
      </Group>
      <Group>
        <div className="grid grid-cols-2 gap-x-1">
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
      </Group>
      <Group>
        <PanelLabel>Width</PanelLabel>
        <div className="grid grid-cols-[repeat(auto-fit,minmax(44px,1fr))]">
          {PEN_WIDTHS.map((width) => (
            <ChromeButton
              key={width}
              label={`Width ${width}`}
              pressed={width === pen.width}
              className={cn(
                "relative px-0 font-mono text-xs tabular-nums",
                width === pen.width && TICK,
              )}
              onClick={() => onEdit({ width })}
            >
              {width}
            </ChromeButton>
          ))}
        </div>
      </Group>
      <Group>
        <PanelItem
          label="Hold for shapes"
          on={shapeHold}
          onPress={() => onPrefer({ shapeHold: !shapeHold })}
        >
          <Sign of={Shapes} />
        </PanelItem>
        <PanelItem
          label="Left-handed"
          on={leftHanded}
          onPress={() => onPrefer({ leftHanded: !leftHanded })}
        >
          <Sign of={Hand} />
        </PanelItem>
        <PanelItem
          label="Hide tools while writing"
          on={hideWhileWriting}
          onPress={() => onPrefer({ hideWhileWriting: !hideWhileWriting })}
        >
          <Sign of={PanelLeftClose} />
        </PanelItem>
        {finger && (
          <PanelItem
            label="Draw with finger"
            on={finger.on}
            onPress={() => finger.onChange(!finger.on)}
          >
            <Sign of={Fingerprint} />
          </PanelItem>
        )}
        {onPenOnly && (
          <PanelItem label={PEN_ONLY} on={penOnly} onPress={() => onPenOnly(!penOnly)}>
            <Icon name="penOnly" />
          </PanelItem>
        )}
      </Group>
    </>
  );
}
