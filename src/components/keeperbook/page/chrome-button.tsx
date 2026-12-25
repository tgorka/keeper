import type { ComponentProps, Ref } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

export interface ChromeButtonProps extends Omit<ComponentProps<"button">, "type"> {
  /** Its name for tooltips and for assistive technology. */
  readonly label: string;
  readonly pressed?: boolean;
  readonly ref?: Ref<HTMLButtonElement>;
}

/** Keeper's quiet button at the size a pen and a finger need: 44 by 44. */
export function ChromeButton({ label, pressed, className, ...props }: ChromeButtonProps) {
  return (
    <Button
      type="button"
      variant="ghost"
      title={label}
      aria-label={label}
      aria-pressed={pressed}
      className={cn(
        "h-auto min-h-11 border-0 min-w-11 touch-manipulation gap-2 rounded-sm px-2.5 font-normal transition-none active:not-aria-[haspopup]:translate-y-0 aria-pressed:bg-secondary [&_svg:not([class*='size-'])]:size-5",
        // The outline stands inside: a rail cuts off what is around its buttons.
        "focus-visible:border-transparent focus-visible:ring-0 focus-visible:outline-2 focus-visible:outline-ring focus-visible:outline-solid focus-visible:-outline-offset-2",
        "forced-colors:aria-pressed:outline-2 forced-colors:aria-pressed:outline-solid",
        className,
      )}
      {...props}
    />
  );
}
