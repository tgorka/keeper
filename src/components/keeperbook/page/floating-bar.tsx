import { type ComponentProps, type RefObject, useLayoutEffect, useRef } from "react";
import type { ScreenBox } from "@/lib/keeperbook/tools";
import { cn } from "@/lib/utils";
import { useRoving } from "./roving";
import { usePressing } from "./use-press";

const GAP = 12;

/** Centred above the box, below it when the header is in the way, and always inside the page's window. */
export function barPlace(
  box: ScreenBox,
  bar: { readonly width: number; readonly height: number },
  area: { readonly width: number; readonly height: number },
  clearTop: number,
  clearFoot = 0,
): { readonly left: number; readonly top: number } {
  const clamp = (value: number, most: number) => Math.max(GAP, Math.min(most, value));
  const above = box.y - bar.height - GAP;
  const top = above < clearTop ? box.y + box.height + GAP : above;
  return {
    left: clamp(box.x + box.width / 2 - bar.width / 2, area.width - bar.width - GAP),
    top: clamp(top, area.height - bar.height - GAP - clearFoot),
  };
}

export interface FloatingBarProps extends Omit<ComponentProps<"div">, "ref"> {
  readonly label: string;
  readonly ref?: RefObject<HTMLDivElement | null>;
  /** What it belongs to: a box in client coordinates or an element that is measured. */
  readonly target: ScreenBox | RefObject<HTMLElement | null>;
  readonly clearTop: number;
  /** What stands at the foot of the page and is not covered. */
  readonly clearFoot?: number;
  /** The bar is placed again when one of these changes. */
  readonly follow?: readonly unknown[];
}

export function FloatingBar({
  label,
  target,
  clearTop,
  clearFoot = 0,
  follow = [],
  className,
  ref: given,
  onKeyDown,
  ...props
}: FloatingBarProps) {
  const own = useRef<HTMLDivElement>(null);
  const ref = given ?? own;
  const onArrow = useRoving(ref);
  const pressing = usePressing();
  // `follow` says when the target may have moved.
  useLayoutEffect(() => {
    // Held while one of its buttons is pressed; it goes after its box when that is done.
    if (pressing) return;
    const bar = ref.current;
    const area = bar?.offsetParent;
    if (!bar || !(area instanceof HTMLElement)) return;
    const box = "current" in target ? target.current?.getBoundingClientRect() : target;
    if (box === undefined) return;
    const origin = area.getBoundingClientRect();
    const place = barPlace(
      { x: box.x - origin.x, y: box.y - origin.y, width: box.width, height: box.height },
      { width: bar.offsetWidth, height: bar.offsetHeight },
      { width: area.clientWidth, height: area.clientHeight },
      clearTop,
      clearFoot,
    );
    bar.style.left = `${place.left}px`;
    bar.style.top = `${place.top}px`;
  }, [ref, target, clearTop, clearFoot, pressing, ...follow]);
  return (
    <div
      ref={ref}
      role="toolbar"
      aria-label={label}
      data-keeperbook-chrome=""
      onKeyDown={(event) => {
        onArrow(event);
        onKeyDown?.(event);
      }}
      className={cn(
        "pointer-events-auto absolute z-20 flex max-w-[calc(100%-24px)] overflow-x-auto rounded-xl border border-border bg-card p-[3px] text-foreground text-sm",
        className,
      )}
      {...props}
    />
  );
}
