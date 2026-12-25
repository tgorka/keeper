import { type ReactNode, useEffect, useState } from "react";
import { nativeWetInk } from "@/lib/keeperbook/native-wet-ink";
import type { NativeWetInk } from "@/lib/keeperbook/wet-ink";
import { WetInkContext } from "./canvas/wet-ink-context";

/**
 * Gives the page below it the native layer that draws the wet stroke, where this device has one (KB/AD-16):
 * keeper on Android from version 10. Until the layer is up, and everywhere else, the page draws it.
 */
export function NativeInkProvider({ children }: { readonly children: ReactNode }) {
  const [ink, setInk] = useState<NativeWetInk | null>(null);

  useEffect(() => {
    let closed = false;
    let mine: NativeWetInk | null = null;
    void nativeWetInk().then((layer) => {
      if (closed) {
        layer?.release();
        return;
      }
      mine = layer;
      setInk(layer);
    });
    return () => {
      closed = true;
      mine?.release();
      setInk(null);
    };
  }, []);

  return <WetInkContext value={ink}>{children}</WetInkContext>;
}
