/**
 * Under `Opening the river map…`, once it has stood for a while (all-in-river E04-REQ-04): the key that shows the menu, so that nobody
 * sits before a sentence alone. It hangs under the sentence, which stays where it is. The shell says it to whoever hears the screen, once
 * for the whole wait: this line is drawn anew when the River has joined and its map is still loading.
 */
import { menuMeanwhile } from "@/lib/side-menu";
import { useSideMenu } from "@/lib/stores/side-menu";

export function MenuMeanwhile() {
  const long = useSideMenu((s) => s.long);
  return long ? (
    <span
      data-slot="menu-meanwhile"
      className="absolute top-full left-1/2 w-max -translate-x-1/2 pt-1"
    >
      {menuMeanwhile()}
    </span>
  ) : null;
}
