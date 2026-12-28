/** The one note editor in the frame, which keeper's shell brings: the first note that is opened loads it. */
import type { ComponentType } from "react";
import { type PressedPart, pressedPart } from "../pressed";
import type { JourneyNotesShell, NoteInFrameProps } from "../shell-port";

type NoteEditorPart = PressedPart<ComponentType<NoteInFrameProps>>;
const parts = new WeakMap<JourneyNotesShell["editor"], NoteEditorPart>();

export function noteEditorOf({ editor }: JourneyNotesShell): NoteEditorPart {
  const part = parts.get(editor) ?? pressedPart("this note", editor);
  parts.set(editor, part);
  return part;
}
