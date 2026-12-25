import type { ReactNode, RefObject } from "react";
import { Popover, PopoverAnchor, PopoverContent } from "@/components/ui/popover";
import { cn } from "@/lib/utils";
import { ChromeButton } from "./chrome-button";
import { Icon } from "./icons";
import { usePageLook } from "./look";

export interface ChromePopoverProps {
  readonly title: string;
  /** The button it belongs to. */
  readonly anchor: RefObject<HTMLElement | null>;
  /** Beside the rail, on the side where the page is, or under the header. */
  readonly beside?: "left" | "right" | "top";
  /** Under a button at the left of its bar it grows to the right. */
  readonly fromStart?: boolean;
  readonly children: ReactNode;
  onClose(): void;
}

/** Keeperbook's one menu: it opens at once, scrolls inside itself, and a press on the paper still writes. */
export function ChromePopover({
  title,
  anchor,
  beside,
  fromStart = false,
  children,
  onClose,
}: ChromePopoverProps) {
  const { style } = usePageLook();
  return (
    <Popover
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <PopoverAnchor virtualRef={anchor as RefObject<HTMLElement>} />
      <PopoverContent
        aria-label={title}
        side={beside ?? "bottom"}
        align={beside === undefined && !fromStart ? "end" : "start"}
        alignOffset={beside === undefined ? 0 : -4}
        sideOffset={beside === undefined ? 8 : 12}
        collisionPadding={12}
        data-keeperbook-chrome=""
        style={style}
        className={cn(
          "max-h-(--radix-popover-content-available-height) w-[min(320px,calc(100vw-24px))] gap-0 overflow-y-auto rounded-xl border border-border bg-card p-2 text-foreground shadow-none ring-0 data-closed:animate-none data-open:animate-none",
          beside !== undefined && "max-w-[calc(100vw-88px)]",
        )}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          const panel = event.currentTarget;
          if (!(panel instanceof HTMLElement)) return;
          const first =
            panel.querySelector<HTMLElement>("[data-first-focus]") ??
            panel.querySelector<HTMLElement>('[aria-pressed="true"]') ??
            panel.querySelector<HTMLElement>("button, input");
          first?.focus({ preventScroll: true });
          if (first instanceof HTMLInputElement) first.select();
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          const { activeElement } = document;
          // Something else was pressed: what it focused keeps the focus.
          if (activeElement === null || activeElement === document.body) {
            anchor.current?.focus({ preventScroll: true });
          }
        }}
        onInteractOutside={(event) => {
          // The button itself closes its menu.
          if (event.target instanceof Node && anchor.current?.contains(event.target)) {
            event.preventDefault();
          }
        }}
      >
        <div className="flex min-h-11 items-center">
          <h2 className="grow px-2 text-title">{title}</h2>
          <ChromeButton label="Close" onClick={onClose}>
            <Icon name="close" />
          </ChromeButton>
        </div>
        {children}
      </PopoverContent>
    </Popover>
  );
}

export function PanelLabel({ children }: { readonly children: ReactNode }) {
  return (
    <h3 className="px-2 pt-3 pb-1 font-medium text-meta text-muted-foreground uppercase tracking-[0.08em]">
      {children}
    </h3>
  );
}

export interface PanelItemProps {
  readonly label: string;
  /** `undefined`: an action, not a choice. */
  readonly on?: boolean;
  /** What it does, where its name alone does not say so. */
  readonly words?: string;
  readonly children?: ReactNode;
  readonly className?: string;
  readonly disabled?: boolean;
  onPress(): void;
}

/** A row of a menu; a choice shows its check and never only a colour. */
export function PanelItem({
  label,
  on,
  words,
  children,
  className,
  disabled,
  onPress,
}: PanelItemProps) {
  return (
    <ChromeButton
      label={label}
      pressed={on}
      disabled={disabled}
      aria-description={words}
      className={cn(
        "w-full justify-start whitespace-normal text-left",
        words !== undefined && "py-1.5",
        className,
      )}
      onClick={onPress}
    >
      {children}
      <span className="min-w-0 grow">
        {label}
        {words !== undefined && (
          <span className="block text-meta text-muted-foreground">{words}</span>
        )}
      </span>
      {on && <Icon name="check" />}
    </ChromeButton>
  );
}
