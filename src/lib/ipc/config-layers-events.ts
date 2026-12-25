/**
 * Live refresh listener for the personal drive's `settings/keeper.toml` layer
 * (Home 4.4), kept out of `@/lib/stores/config-layers` so the river's web
 * extension never pulls in `@tauri-apps/api/event`.
 */
import { listen } from "@tauri-apps/api/event";

/** Mirrors `CONFIG_LAYERS_CHANGED_EVENT` in `hq_ipc.rs`. */
export const CONFIG_LAYERS_CHANGED_EVENT = "config-layers-changed";

/** Subscribe to {@link CONFIG_LAYERS_CHANGED_EVENT}; resolves with an unlisten function. */
export async function listenConfigLayersChanged(onChanged: () => void): Promise<() => void> {
  return await listen(CONFIG_LAYERS_CHANGED_EVENT, () => {
    onChanged();
  });
}
