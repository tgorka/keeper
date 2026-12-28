/** What is said of a laptop's own microphone while the lid is closed: it hears nothing then. */

export const LID_TITLE = "The lid is closed";
/** Record all the same: the microphone is heard again once the lid is open. */
export const LID_ANYWAY_LABEL = "Start anyway";

/** The lid was opened while the question stood, or another microphone is taken now. */
export const LID_READY_TITLE = "Ready to record";
export const LID_READY_LABEL = "Start recording";

/** What the closed lid does to the microphone called `name`. */
export function lidSentence(name: string): string {
  return `It switches “${name}” off. Open the lid or choose another microphone.`;
}
