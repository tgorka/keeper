/**
 * How a `keeper://` link pressed on a surface is opened, for surfaces that windows without a shell have too.
 *
 * Opening one switches the shell's view, and no separate window may load the shell registry (124.2-AC6). So the main
 * window's opener ({@link openKeeperLink} in `open-link.ts`) puts itself here when it is loaded, and a surface asks here.
 * Where there is no shell nothing opens, and the answer says so.
 */
type LinkOpener = (link: string) => Promise<boolean>;

let opener: LinkOpener | null = null;

/** The main window's way to open a link. */
export function setLinkOpener(open: LinkOpener | null): void {
  opener = open;
}

/** Opens `link` where this window can; answers whether it opened. */
export async function pressLink(link: string): Promise<boolean> {
  return opener === null ? false : await opener(link);
}
