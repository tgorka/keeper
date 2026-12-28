# Keeperbook

A Keeperbook page is a note one can write on anywhere: with a pen, a finger, a mouse or a keyboard.
It is one file, `<name>.page.html`, on a drive, with its pictures in `assets/` beside it.
The code is in `src/lib/keeperbook/`: `format.ts` reads and writes the file, `page-model.ts` holds an open page.

## The file

Complete HTML in UTF-8 with `\n` line ends. An ordinary browser shows it without keeper; nothing in it runs or loads from the
network. **One element, one line** — bands, strokes, text boxes and pictures each stand on a line of their own, so that a text merge keeps them whole.

```html
<!doctype html>
<html lang="en" data-keeper-page="1">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none';style-src 'unsafe-inline';img-src 'self' file: data:">
<meta name="referrer" content="no-referrer">
<title>Tuesday</title>
<style>/* keeper page style 1 */ … inks for light and dark paper, templates, elements, on one line …</style>
</head>
<body>
<main class="page ruled" data-template="ruled" style="width:1200px">
<section id="b4k2m9x7qa">
<svg id="e8f3a1c0dz" class="s blue" style="left:120px;top:3px" data-p="346"><path d="m4 2 12 8 9-3"/></svg>
<div id="k0c7r5m2ab" class="t" data-r="3" style="left:80px;top:10px;width:420px">Words with <b>weight</b>.<br>Second line.</div>
<img id="p1q8w3e6ty" class="i" style="left:600px;top:0px;width:320px;height:200px" src="assets/4f1c0d2e.png" alt="">
</section>
</main>
</body>
</html>
```

- A **band** is a `<section>`, 40 units high. Its opening line, its elements and its closing line make up the page from top to bottom.
  Making room inserts empty bands (`<section id="…">` and `</section>`, two lines); what is below moves by itself.
- An **element** stands in the band where it begins: a stroke where the nib first touched, a text box or a picture at its top edge.
  `left` counts from the page, `top` from the band. It may reach over other bands.
- A **stroke** (`s`) is a centre line: `d` is one relative move and relative lines in whole tenths of a unit; the style scales the path by 0.1.
  The first move is the part of a unit that `left` and `top` leave out. A tap is `m4 2h0`.
  `data-p` holds the pressure of each point, one character of `0-9a-zA-Z` for 0..1; without it the line is even.
  The class also names the kind (`marker`, `shape`; none for a pen), the ink (none for `ink`) and the width in tenths:
  `w12 w18 w32 w50 w80 w320`, none for 24. Any other width is `stroke-width` on the path.
- A **text box** (`t`) is `small`, `large` or neither, and names its ink like a stroke. Its words are the HTML of the next section.
- `data-r` is the revision; without it, 1. A change of a stroke or a picture replaces its whole line with a higher one.
- `data-text` is reserved for recognised handwriting. A foreign `data-…` attribute, a foreign ink and a title stay with their element when keeper changes it;
  `data-…` attributes go when the shape of the stroke changes.
- Colours are names. `<html data-theme="light">` or `"dark"` overrides the reader's own setting.

keeper writes attributes in the order shown, `id` first: a merge that tears the common beginning off a line then leaves all that is needed to read it.
**Reading takes any order**, any quotes, and attributes keeper does not know. An element that is spread over several lines is kept in the file and not drawn.

### Words

`b i u s mark code br ul ol li`, and `a` with an `http`, `https`, `mailto` or `keeper` address. A list to tick off is `<ul class="todo">` with
`<li>` and `<li class="done">`. Everything else becomes plain text; what stands in `script`, `style` and the like is dropped (`sanitize.ts`).
A picture is `assets/<name>` with a plain name; any other address is not shown.

## Changing a page

- A new element is one new line at the end of its band. A changed stroke or picture is one whole new line for the old one.
- Words are changed letter by letter where they stand; no tag and no entity is cut. `data-r` stays.
- A text box that changes its look or moves within its band has only its attributes replaced. When it moves to another band, a new line is written there,
  with an id of its own behind a dot (`id="k0c7r5m2ab.x3f9a1"`), and the old line stays as an empty **husk** (`class="u"`, not shown):
  what somebody types into the old line at that moment lands in the husk and belongs to the box. `u` may have the look and the place of a box behind
  it, as `t` has.
- Only a band without an element and without an unread line is closed. The last band stays.

## Reading a merged file

A merge can leave traces, and none may cost a stroke:

- Two lines with one id: the higher `data-r` counts, then the later line. The next change of a stroke or picture removes the other; the other line of a text box
  becomes a hidden copy (`class="v"`), because its words count.
- The words of a box are those of its line, joined with what only its copies hold, then with what its husks hold.
- **A husk with letters and no box of its id** is a box itself: somebody typed into it while it went. It stands where its line says, or at the left margin of its
  band where the line says nothing, and shows the letters of all husks of its id. The next change of it makes it `t` again. An empty husk is nothing, and
  so is one with blanks alone or with tags without a word. Where a removal left it (`u` with a revision and the look), it is no
  piece of a torn box either: somebody took the box away. A husk of a move (`class="u"` alone) says only that the box stands on another line; if there is
  none, a merge tore it, and whoever had it brings it back.
- Every element of a line is read, whatever stands around it. What is left between the elements is one of three things:
  - **A remnant**: attributes without their tag, in the form keeper writes them (`class`, `data-r`, `id`, `style` with places and sizes). One person changed
    a text box while another removed it. It is nobody's work: it is not told, and the next act that changes an element of that band takes it away.
    Attributes inside a tag that another program wrote over several lines are no remnant.
  - **Words**: letters outside every tag, one is enough. Somebody typed them into a box that another person removed at that moment; the removal took the box as
    the other saw it, not what was typed meanwhile. They have no place of their own any more, so they are not drawn, but they stay in the file, through
    every change of the elements around them, their band is not closed, and the page says that some parts of it can't be shown.
  - **A piece of an element**: the beginning of a tag with something in it, or a value such as `d`. It stays and is told like words.
- An element outside any band belongs to the band before it, or to the first. Two bands with one id: the second counts as a band of its own.

What a page shows follows from its text alone: people with the same text see the same page.

## Comparing two versions

Never compare pages letter by letter. Two strokes look alike, so such a comparison tells "one removed, another written" as an edit of the first,
and somebody who removes the first at the same moment takes letters out of the second.
`pageSplices` (`page-diff.ts`) compares each line with itself only, and letters only inside a text box.

- A closing line belongs to its band: who replaces or closes a band takes its end with it.
- Of several boxes with one id a line is first itself, then the one with the same attributes, then the next in order.
- Beyond any limit of the letter comparison, what both texts have in common is still kept. Replacing the whole words instead would bring back what
  somebody else deleted.
- Both sides may put in the same line; it can then stand in the file twice, and the reader counts it once.

`src/lib/keeperbook/testdata/page-diff.vectors.json` holds the cases for every implementation.

## What is kept until the file has it

A page's unsent work is a journal on the device (`session/journal.ts`): what the person did, element by element, one
journal for each window. An act leaves it only when the page's file is known to hold it. "Saved" on the lamp means less:
the server has it in the live file.

A page that is closed with work left is sent by itself (`session/send-waiting.ts`), whatever view is shown: at once when the
link to its server is back or keeper comes to the front, else every half minute, and ever more seldom where the drive
refuses it. One page after another is opened, joined live and closed again, so it takes one live place at most. A page
somebody has open in the window is left to its own session, and pictures that wait alone need no page opened. While
nothing waits, nothing is asked or read. When keeper starts, it only looks whether anything waits (`waits.ts`).

A page is found again from its file, or from its live text, and the acts that are missing there are done again. Whether an
act is missing is a fact wherever somebody knows it:

- **The same opening of the live file.** With each edit the page names the last act of each window that its text then
  holds. The core writes these numbers into the live file's Yjs document, in a map called `holds` beside the text, in one
  step with the letters. So they are on the disk, in the outbox and at the server exactly when the letters are, also when
  the app was killed before any answer came, or the device lost its copy. `files.live_join` answers them with the
  `opening`. An edit whose acts are all there already changes nothing. The map is no part of the text or the file.
- **A file that was put.** The device knows the digest of the bytes it gave away and looks for it in the file's versions.

It is a guess in two cases, and then the text is asked, word by word:

- **Another opening.** The server closes a live file nobody has open for five minutes, and makes the next one from the
  file's text alone: its map is empty. This device's draft carries the numbers over if it kept one.
- **An older core or server** that keeps no such map or no versions.

A guess goes for keeping: a word may then stand twice, where somebody else wrote inside it meanwhile.

What was typed without a connection is no guess, also in another opening, while this device has its draft: the server takes
the late edit into the new opening, where it lies without a place under its author and number, or it refuses it. Either way
it is known not to have arrived where it was made, and neither did anything after it. The core brings those edits in as they
are, so two people's same word in the same place stands twice.

There is one thing it may drop, and it is accepted: **the same letters in the same place may come out once, where one of the two
edits was just leaving when the line was cut.** The page is closed and opened anew before that person is back, and nobody can say
whether the edit had arrived. The core waits up to two seconds for the server's answer, and without one it compares the texts,
which cannot tell "both wrote it" from "it had arrived". The limits of this:

- only another opening of the live file, never the same one, where the numbers of `holds` tell;
- only the same letters, in the same place. Other letters there, and the same letters one place further, stay both;
- never a stroke or a picture: each has an id of its own, however alike two of them are.

Whatever else is dropped is a fault. `src/lib/keeperbook/real/equal.trial.ts` tries these limits on a real server, with edits
made while the line was cut.

Who opens a page at the very moment somebody else closes it may be told that they are offline, though they are not: the core
waits five seconds for a live file that is already gone. Nothing is lost, and the next try is live at once.

A stroke that somebody erased while a killed or disconnected window still had it to bring may be drawn again. And where the
live text names a stroke that it does not have, nothing it names is believed, and everything is said once more.

One run of typing keeps at most 32 acts, and those on their way to the core, however long the connection is away.
