/**
 * Files dropped on a window whose page is told of them by keeper (D-53): the messages window, which has
 * no event of Tauri's. The room and its open thread both hear, and one of them takes the files, by where
 * they fell, as in the main window.
 */

export interface WindowDrop {
  paths: string[];
  position: { x: number; y: number };
}

const hearers = new Set<(drop: WindowDrop) => void>();

/** Hear of every drop keeper tells this page of, until the answer is called. */
export function onWindowDrop(heard: (drop: WindowDrop) => void): () => void {
  hearers.add(heard);
  return () => {
    hearers.delete(heard);
  };
}

/** keeper told this page of `drop`. With no chat open nobody takes it. */
export function droppedHere(drop: WindowDrop): void {
  for (const heard of [...hearers]) heard(drop);
}
