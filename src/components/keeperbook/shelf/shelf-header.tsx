import { ArrowLeft, Moon, Sun } from "lucide-react";
import type { ReactNode, Ref } from "react";
import { Button } from "@/components/ui/button";
import type { PaperTheme } from "@/lib/keeperbook/page-style";

/** The bar over the shelf and over a note that is read: 52 px below the safe area, one line under it. */
export function ShelfBar({ children }: { readonly children: ReactNode }) {
  return (
    <header className="flex h-[calc(var(--safe-top)+var(--phone-header))] shrink-0 items-center gap-1 border-b bg-card pt-[var(--safe-top)] pr-[calc(12px+var(--safe-right))] pl-[calc(12px+var(--safe-left))]">
      {children}
    </header>
  );
}

export function BackButton({
  label,
  onBack,
  ref,
}: {
  readonly label: string;
  readonly onBack: () => void;
  readonly ref?: Ref<HTMLButtonElement>;
}) {
  return (
    <Button
      ref={ref}
      variant="ghost"
      size="icon"
      className="-ml-2 size-11 rounded-sm"
      aria-label={label}
      title={label}
      onClick={onBack}
    >
      <ArrowLeft aria-hidden="true" className="size-5" strokeWidth={1.65} />
    </Button>
  );
}

/** Changes the paper between day and night; absent where the host cannot. */
export function ThemeButton({
  theme,
  onTheme,
}: {
  readonly theme: PaperTheme;
  readonly onTheme: ((theme: PaperTheme) => void) | undefined;
}) {
  if (onTheme === undefined) {
    return null;
  }
  const next = theme === "dark" ? "light" : "dark";
  const label = next === "dark" ? "Dark paper" : "Light paper";
  const Icon = next === "dark" ? Moon : Sun;
  return (
    <Button
      variant="ghost"
      size="icon"
      className="size-11 rounded-sm"
      aria-label={label}
      title={label}
      onClick={() => onTheme(next)}
    >
      <Icon aria-hidden="true" className="size-5" strokeWidth={1.65} />
    </Button>
  );
}
