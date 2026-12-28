---
id: D-115
title: "An open file has one frame and two rooms on the River's map"
date: "2026-12-25"
status: decided
story: "river writing stone 3"
amends: []
---

# D-115: An open file has one frame and two rooms on the River's map

A file opened from the map covered all of it: the map was inert, five bars stood over the first line, and the conversation beside the
map was a second one. The owner asked for editing "in the map that keeps the design, and the conversation next to it". Now it lies on the
face of the writing stone.

- **One viewer, two rooms.** The frame gives a file the `stone`, the default where the map is wide enough, or the `full` room, which is
  what there was. Between them only the box around the viewer changes. A second viewer would lose the cursor, the undo and a live
  session, and two of one file in a window write over each other.
- **The box lies beside the map in the page, not in it**, because the full room makes the map inert and an inert element cannot hold a
  live one. On the stone it is placed from the map's own layout. The price: what unfolds over the stones has to know of it. The search
  bar hides the file while it unfolds; its place is kept.
- **The frame is for any viewer.** It draws the bar from data and knows no kind of file. The contract is
  `src/lib/viewers/file-frame.ts`, agreed with Keeperbook, whose canvas stands on the same frame. Its tools go into an element on the
  rock by a portal, so that they keep their own state.
- **The title is cut last.** Where the bar has no room for all of it, first the badge goes, then the controls a viewer calls `spare`
  (`FileControl.spare`, also out of their group: a page's − and +, while the zoom's number stays); they stand under More. What gives way
  follows from the bar's own width and what is said in it, never from what giving way changes, and nothing in the bar moves under a pen.
- **The file is asked before it goes**, at every way off it, in one place (`FileDoor`). For text that is today's question over unsaved
  text. It is not asked of somebody who wrote nothing: what others wrote in a live file is kept as a draft that says so.
- **An open file has one name for as long as it is open** (`LeafKey`, `src/lib/leaf-key.ts`; all-in-river 3.1 step 2): the node it is on
  the map, or its entry in a drive where the map had none when it was opened, or the note it is in a vault, which may have no file in any
  drive yet (3.4). The frame's key and the `node.id` its host is given are that
  name. A node that comes later is written beside it (`found`) and never in its place, for another name is another file: it would be mounted
  anew, and the cursor, the undo and a stroke under the pen would be gone. Two open files are compared by all they are known by (`isSameLeaf`).
- **An open file is a step** of Back and Forward, on the stone. On a map without the writing stone it is none, as before.
- **The river's colours are keeper's night tokens** on the frame's own parts, in either theme, with the river's own over them. A viewer
  that speaks to the frame keeps keeper's theme on its paper. A note has none: on the stone it is written on the rock, as any other
  text is, by the wrapper around its editor (`note-in-frame.tsx`), and in the full room it has the ground a text file has there.
- **Refused:** a second, smaller editor for the stone; scaling the full view down, which puts a pen beside its line; closing the file
  without a word and keeping a draft, since drafts live as long as keeper runs and nothing on the map would say there is one.
- **Open:** the main window's close asks no file, as before: it hides keeper, and on a Linux desktop without a tray it quits. Links that lead to
  a file are not drawn on the stone while it is open. A page of Keeperbook has the full room until its tools stand on the rock.
- **Status / owner:** built 2026-12-25 to the picture the owner chose; the owner has not seen it in the app yet.
