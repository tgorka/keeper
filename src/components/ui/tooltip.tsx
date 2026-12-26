import { Slot, Tooltip as TooltipPrimitive } from "radix-ui";
import type * as React from "react";
import { createContext, useContext } from "react";

import { cn } from "@/lib/utils";

function TooltipProvider({
  delayDuration = 0,
  ...props
}: React.ComponentProps<typeof TooltipPrimitive.Provider>) {
  return (
    <TooltipPrimitive.Provider
      data-slot="tooltip-provider"
      delayDuration={delayDuration}
      {...props}
    />
  );
}

function Tooltip({ ...props }: React.ComponentProps<typeof TooltipPrimitive.Root>) {
  return <TooltipPrimitive.Root data-slot="tooltip" {...props} />;
}

function TooltipTrigger({ ...props }: React.ComponentProps<typeof TooltipPrimitive.Trigger>) {
  return <TooltipPrimitive.Trigger data-slot="tooltip-trigger" {...props} />;
}

function TooltipContent({
  className,
  sideOffset = 0,
  children,
  ...props
}: React.ComponentProps<typeof TooltipPrimitive.Content>) {
  return (
    <TooltipPrimitive.Portal>
      <TooltipPrimitive.Content
        data-slot="tooltip-content"
        sideOffset={sideOffset}
        className={cn(
          "z-50 inline-flex w-fit max-w-xs origin-(--radix-tooltip-content-transform-origin) items-center gap-1.5 rounded-md bg-popover px-3 py-1.5 text-xs text-popover-foreground shadow-md ring-1 ring-foreground/10 has-data-[slot=kbd]:pr-1.5 data-[side=bottom]:slide-in-from-top-2 data-[side=left]:slide-in-from-right-2 data-[side=right]:slide-in-from-left-2 data-[side=top]:slide-in-from-bottom-2 **:data-[slot=kbd]:relative **:data-[slot=kbd]:isolate **:data-[slot=kbd]:z-50 **:data-[slot=kbd]:rounded-sm data-[state=delayed-open]:animate-in data-[state=delayed-open]:fade-in-0 data-[state=delayed-open]:zoom-in-95 data-open:animate-in data-open:fade-in-0 data-open:zoom-in-95 data-closed:animate-out data-closed:fade-out-0 data-closed:zoom-out-95",
          className,
        )}
        {...props}
      >
        {children}
        <TooltipPrimitive.Arrow className="z-50 size-2.5 translate-y-[calc(-50%_-_2px)] rotate-45 rounded-[2px] bg-popover fill-popover" />
      </TooltipPrimitive.Content>
    </TooltipPrimitive.Portal>
  );
}

export const HOVER_HINT_DELAY_MS = 500;

export function HoverHint({
  label,
  detail,
  side = "top",
  children,
}: {
  label: string;
  detail?: string;
  side?: "top" | "right" | "bottom" | "left";
  children: React.ReactNode;
}): React.JSX.Element {
  return (
    <TooltipProvider delayDuration={HOVER_HINT_DELAY_MS} skipDelayDuration={0}>
      <Tooltip delayDuration={HOVER_HINT_DELAY_MS}>
        <TooltipTrigger asChild>{children}</TooltipTrigger>
        <TooltipContent
          side={side}
          sideOffset={4}
          collisionPadding={8}
          className="max-w-[min(320px,calc(100vw-16px))] flex-col items-start gap-1 whitespace-normal text-xs leading-4"
        >
          <strong className="w-full break-words font-semibold [overflow-wrap:anywhere]">
            {label}
          </strong>
          {detail && (
            <span className="w-full break-words font-normal text-muted-foreground [overflow-wrap:anywhere]">
              {detail}
            </span>
          )}
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}

/**
 * Beside a native view that lies over the page a hint of the page's could stand under it, or would hide
 * it: there the hint is the system's own, which is a window of its own.
 */
export const SystemHints = createContext(false);

export function IconHint({
  label,
  side = "top",
  children,
}: {
  label: string;
  side?: "top" | "right" | "bottom" | "left";
  children: React.ReactNode;
}): React.JSX.Element {
  if (useContext(SystemHints)) return <Slot.Root title={label}>{children}</Slot.Root>;
  return (
    <HoverHint label={label} side={side}>
      {children}
    </HoverHint>
  );
}

export { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger };
