// Conflict-copy copy, said the same way for a git-sync folder (the Sync pane)
// and for a drive's folder on this device (story 119.3, UX-DR-E119-4).
// Explains what happened to both versions, plainly.

export const SYNC_CONFLICT_TITLE = "Conflict copies";
export const SYNC_CONFLICT_SENTENCE =
  "This folder and the remote changed the same file. The remote version kept the original name, and your version was saved beside it under the name below. Nothing was overwritten.";
/** Over the files in two versions on the stone of Sync, where each of its versions is a row to open. */
export const SYNC_CONFLICT_LEAD =
  "Two devices changed the same file, and both versions are kept. Take what you need from the copy, then delete it.";
/** The same where the file itself is gone from one of them: nothing is said of deleting what is left. The stone shows two lines of it. */
export const SYNC_CONFLICT_LEAD_LEFT =
  "Two devices changed the same file. Where the file itself is gone, the copy is all that is left of it.";
export const SYNC_CONFLICT_NOTE =
  "Delete a copy once you have taken what you need from it — it leaves this list on its own.";
