/**
 * What is on its way says so (all-in-river, Story 4.5): not at once, for most is there before anybody could read it. What failed says so
 * itself, where it is.
 */
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** Longer than this nobody looks at an empty place without a word. */
export const COMING_MS = 300;

/** `does`: "Reading", "Opening". */
export function Coming({
  does = "Reading",
  what,
  className,
}: {
  does?: string;
  what: string;
  className?: string;
}) {
  const [late, setLate] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), COMING_MS);
    return () => clearTimeout(timer);
  }, []);
  return late ? (
    <p role="status" className={cn("text-muted-foreground text-sm", className)}>
      {does} {what}…
    </p>
  ) : null;
}

/** What could not be read, by its name, and the way to ask again. */
export function NotRead({ what, onAgain }: { what: string; onAgain(): void }) {
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm">
      <p role="alert" className="text-destructive">
        {what} could not be read.
      </p>
      <Button type="button" size="xs" variant="outline" onClick={onAgain}>
        Try again
      </Button>
    </div>
  );
}
