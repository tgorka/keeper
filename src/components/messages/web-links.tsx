/**
 * What a web link does in the messages window (E05-REQ-08): the window stays on its own document, and
 * the link opens in the browser once the person has read its address and said so. Rust refuses the
 * window any other document besides (`messages_window::stays`).
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useState } from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { sayFailure } from "@/lib/failure";

/** What the window may hand to the browser: `capabilities/messages.json`'s list. */
const OUTSIDE = new Set(["http:", "https:", "mailto:"]);

/** The address of the link `event` pressed, when it leads out of this window. */
function pressed(event: MouseEvent): string | null {
  if (event.defaultPrevented || !(event.target instanceof Element)) return null;
  const link = event.target.closest<HTMLAnchorElement>("a[href]");
  if (link === null || !OUTSIDE.has(link.protocol)) return null;
  return link.protocol !== "mailto:" && link.origin === window.location.origin ? null : link.href;
}

export function WebLinks() {
  const [address, setAddress] = useState<string | null>(null);

  useEffect(() => {
    const onPress = (event: MouseEvent) => {
      // `auxclick` is every other button; the middle one asks for a new window, the right one for a menu.
      if (event.button > 1) return;
      const at = pressed(event);
      if (at === null) return;
      event.preventDefault();
      setAddress(at);
    };
    document.addEventListener("click", onPress);
    document.addEventListener("auxclick", onPress);
    return () => {
      document.removeEventListener("click", onPress);
      document.removeEventListener("auxclick", onPress);
    };
  }, []);

  return (
    <AlertDialog open={address !== null} onOpenChange={(open) => !open && setAddress(null)}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Open this link in your browser?</AlertDialogTitle>
          <AlertDialogDescription className="select-text break-all font-mono text-xs">
            {address}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction
            onClick={() => {
              if (address === null) return;
              openUrl(address).catch(
                sayFailure("messages.openLink", "keeper couldn't open the link in your browser."),
              );
            }}
          >
            Open
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
