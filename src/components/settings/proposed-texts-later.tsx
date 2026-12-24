/**
 * The proposed texts of the folders (`proposed-texts.tsx`), in a chunk that comes as Settings is opened:
 * keeper's first one holds none of it, and neither does the map's, which only leads here.
 */
import { lazy, Suspense } from "react";
import { useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";

const ProposedTexts = lazy(async () => ({
  default: (await import("./proposed-texts")).ProposedTexts,
}));

export function ProposedTextsLater({ open }: { open: boolean }) {
  // A phone has none of the commands: what is decided there is decided on a computer.
  const reduced = useIsReducedCapabilityPlatform();
  if (!open || reduced) return null;
  return (
    <Suspense fallback={null}>
      <ProposedTexts />
    </Suspense>
  );
}
