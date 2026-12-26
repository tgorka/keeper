/**
 * The viewer of a Keeperbook page and all it loads, for a test that opens one through the registry: on a busy machine the
 * loading alone takes longer than a test waits for a page.
 */
export async function pageViewerLoaded(): Promise<void> {
  await Promise.all([import("@/lib/viewers"), import("@/components/keeperbook/page-viewer")]);
}
