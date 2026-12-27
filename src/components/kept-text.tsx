import { KeptTextView } from "@/components/kept-text-view";
import { COMPANION_VIEW, useOpensHere } from "@/lib/stores/companion-inside";
import { usePrimaryView } from "@/lib/stores/primary-view";

/** A link may have left an editor whose session or file will never open again. */
export function KeptText() {
  // Nothing of keeper's lies over the companion's client (AA/AD-5): it is there again on any other view.
  const onCompanion = usePrimaryView() === COMPANION_VIEW;
  const besideClient = useOpensHere() && onCompanion;
  return <KeptTextView hidden={besideClient} />;
}
