/**
 * The Notes editor's Graph tab, in a real browser, over the mock shell.
 *
 * The real `NoteEditor` for one note (`?vault=v1&note=n1`): open its
 * properties region and the Graph tab shows for a note on a drive (the mock
 * answers `graph_node_of_note` for vault `v1`) and is absent for any other
 * (`?graphNotes=git`). A page of its own so the tab can be walked without the
 * panel strip's routing.
 */
import ReactDOM from "react-dom/client";
import { NoteEditor } from "@/components/notes/note-editor";
import { installMockShell } from "../mock-shell";
import "../../src/index.css";

installMockShell();

const params = new URLSearchParams(window.location.search);
const vaultId = params.get("vault") ?? "v1";
const noteId = params.get("note") ?? "n1";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <NoteEditor vaultId={vaultId} noteId={noteId} />,
);
