/**
 * The chips a filter is made of, which the current stone (`filters.tsx`) and the search bar share, and the words found in a
 * title. Every string a node supplies is React text (INV-12).
 */
import { type ReactNode, useState } from "react";
import type { GraphRiverPriority } from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";

export const BANDS: GraphRiverPriority[] = ["high", "normal", "low"];
export const KINDS: { id: "Collection" | "Resource"; label: string }[] = [
  { id: "Collection", label: "Folders" },
  { id: "Resource", label: "Files" },
];

/** The words a title holds, with every match of `text` marked (React text only, INV-12). */
export function Highlighted({ title, text }: { title: string; text: string }) {
  const needle = text.trim().toLowerCase();
  if (needle === "") return <>{title}</>;
  const parts: ReactNode[] = [];
  const lower = title.toLowerCase();
  let at = 0;
  for (let found = lower.indexOf(needle); found >= 0; found = lower.indexOf(needle, at)) {
    if (found > at) parts.push(title.slice(at, found));
    parts.push(<mark key={found}>{title.slice(found, found + needle.length)}</mark>);
    at = found + needle.length;
  }
  if (at < title.length) parts.push(title.slice(at));
  return <>{parts}</>;
}

/**
 * A filter that is on or off. One that cannot be pressed now is `aria-disabled`, not `disabled`: a
 * press on a disabled button reaches nobody, and would take the cursor from the field beside it.
 */
export function Chip({
  pressed,
  disabled = false,
  title,
  onClick,
  children,
}: {
  pressed: boolean;
  disabled?: boolean;
  title?: string;
  onClick(): void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-pressed={pressed}
      aria-disabled={disabled || undefined}
      title={title}
      className={cn("journey-chip-button", pressed && "journey-chip-on")}
      onClick={disabled ? undefined : onClick}
    >
      {children}
    </button>
  );
}

/** A chip added from a field: `#tag` or `key=value`. What is not taken stays, to be put right. */
export function AddChip({
  label,
  placeholder,
  onAdd,
}: {
  label: string;
  placeholder: string;
  onAdd(value: string): boolean | Promise<boolean>;
}) {
  const [value, setValue] = useState("");
  return (
    <input
      className="journey-input journey-chip-input"
      aria-label={label}
      placeholder={placeholder}
      value={value}
      onChange={(event) => setValue(event.target.value)}
      onKeyDown={(event) => {
        if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
        event.preventDefault();
        const next = value.trim();
        const then = (taken: boolean) => {
          if (taken) setValue((now) => (now.trim() === next ? "" : now));
        };
        const taken = next === "" || onAdd(next);
        if (typeof taken === "boolean") then(taken);
        else void taken.then(then);
      }}
    />
  );
}
