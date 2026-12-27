/**
 * What earlier runs of keeper left of the files a person picked on an iPhone. keeper deletes a copy
 * only when a drive has the same content; the rest is named here and stays. Rust words it, and there
 * is nothing where it says nothing.
 */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { pickedLeft } from "@/lib/ipc/client";
import type { PickedLeftVm } from "@/lib/ipc/gen/PickedLeftVm";

const logLeft = logFailure("settings.pickedLeft");

export function PickedCopies({ open }: { open: boolean }) {
  const [left, setLeft] = useState<PickedLeftVm | null>(null);
  useEffect(() => {
    if (!open) return;
    let live = true;
    pickedLeft().then((vm) => {
      if (live) setLeft(vm);
    }, logLeft);
    return () => {
      live = false;
    };
  }, [open]);
  if (left === null || left.sentence === null) return null;
  return (
    <div className="flex min-w-0 flex-col gap-1 text-muted-foreground">
      <p>{left.sentence}</p>
      <details>
        <summary className="min-h-11 content-center">Show them</summary>
        <ul className="flex flex-col gap-1">
          {left.files.map((file, at) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: two copies may have one name and size, and the list never moves.
            <li key={at} className="break-words">
              {file}
            </li>
          ))}
        </ul>
      </details>
    </div>
  );
}
