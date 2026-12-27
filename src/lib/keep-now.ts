/**
 * A choice that has to outlive the next moment. Android's WebView writes cookies to the disk up to half a minute after they
 * were set: a keeper that is ended before then has forgotten them, "Pen only" among them, which a person trusts their hand to.
 */
import { logFailure } from "@/lib/failure";
import { choicesKeep } from "@/lib/ipc/client";
import { ANDROID_FACTS } from "@/lib/stores/platform";

const logKeep = logFailure("choices.keep");
let writing = false;
let again = false;

/** What was written to `document.cookie` by now goes to the disk; several at once are written once more, not each. */
export function keepNow(): void {
  if (ANDROID_FACTS === null) return;
  if (writing) {
    again = true;
    return;
  }
  writing = true;
  void choicesKeep()
    .catch(logKeep)
    .finally(() => {
      writing = false;
      if (!again) return;
      again = false;
      keepNow();
    });
}
