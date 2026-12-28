/** The words found in a title. Every string a node supplies is React text (INV-12). */
import type { ReactNode } from "react";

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
