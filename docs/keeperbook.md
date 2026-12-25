# Keeperbook

A Keeperbook page is a note one can write on anywhere: with a pen, a finger, a mouse or a keyboard.
It is one file, `<name>.page.html`, on a drive, with its pictures in `assets/` beside it.

## The file

Complete HTML in UTF-8 with `\n` line ends. An ordinary browser shows it without keeper; nothing in it runs or loads from the
network. **One element, one line** — bands, strokes, text boxes and pictures each stand on a line of their own, so that a text merge keeps them whole.

```html
<!doctype html>
<html lang="en" data-keeper-page="1">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Tuesday</title>
<style>/* keeper page style 1: inks for light and dark paper, templates, elements — on one line */</style>
</head>
<body>
<main class="page ruled" data-template="ruled" style="width:1200px">
<section id="b4k2m9x7qa">
<svg class="s pen blue" id="e8f3a1c0dz" data-r="1" data-p="3467875" style="left:120px;top:3.2px"><path style="stroke-width:24" d="m0 0 12 8 9 -3 …"/></svg>
<div class="t body ink" id="k0c7r5m2ab" data-r="3" style="left:80px;top:10px;width:420px">Words with <b>weight</b>.<br>Second line.</div>
<img class="i" id="p1q8w3e6ty" data-r="1" style="left:600px;top:0px;width:320px;height:200px" src="assets/4f1c0d2e.png" alt="">
</section>
</main>
</body>
</html>
```

- A **band** is a `<section>`, 40 units high. Its opening line, its elements and its closing line make up the page from top to bottom.
  Making room inserts empty bands (`<section id="…">` and `</section>`, two lines); what is below moves by itself.
- An **element** stands in the band where it begins: a stroke where the nib first touched, a text box or a picture at its top edge.
  `left` counts from the page, `top` from the band. It may reach over other bands.
- A **stroke** is a centre line: `d` is one relative move and relative lines in whole tenths of a unit; the style scales the path by 0.1.
  `data-p` holds the pressure of each point, one character of `0-9a-zA-Z` for 0..1; without it the line is even.
- `data-r` is the revision. A change of a stroke or a picture replaces its whole line with a higher one.
- `data-text` is reserved for recognised handwriting.

## Reading a merged file

A merge can leave traces, and none may cost a stroke:

- Two lines with one id: the higher `data-r` counts, then the later line. The next change of that element removes the other.
- Loose characters around an element on its line are ignored. A line with no readable element is kept in the file and not drawn.
- An element outside any band belongs to the band before it. Two bands with one id: the second counts as a band of its own.
