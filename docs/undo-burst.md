# Undoing many changes of one device at once

`keeper-cli files undo-burst` takes back what **one device** did to **one drive** in **one span of time**. It shows what
would come back, asks, and changes nothing without a yes.

It can do this because the server keeps what is needed: a deleted file is still there, a replaced version is kept, and
every change names its device. It runs on any device of a person who may change the drive, and needs nothing from the
device that made the changes.

## How to use it

Every call also says which server and domain it talks to, and as whom, as every `keeper-cli files` command does:

```sh
export KEEPER_FILES_TOKEN=…          # or --token-file <a file only you can read>
files() { keeper-cli files --state ~/keeper-cli-state --url https://hq.example.org \
  --database family --actor ann --client ann.4c1d "$@"; }
```

**1. Find the device and the time.** This only looks. It shows each device that deleted, emptied or set back at least ten
files in the last 30 days (`--at-least` and a span change that):

```sh
files undo-burst --drive main --list
```

```text
2026-05-04 10:12:07 to 2026-05-04 10:14:31
  device ann.7f20 (Ann)
  134 deleted, 130 emptied, 24 set back to an earlier version
  --device ann.7f20 --from-seq 6 --to-seq 171
```

**2. Look at what would come back, and answer.** Copy the last line, or give the span by time:

```sh
files undo-burst --drive main --device ann.7f20 --from "2026-05-04 10:12" --to "2026-05-04 10:14:31"
```

Times are in this computer's time zone, to the second, and the last second is included. An hour that came twice when the
clocks went back is refused: write it with its offset, or use `--from-seq` and `--to-seq`.

Only the whole word `yes`, typed at a terminal, starts it. In a script, through a pipe or with `--json` it only shows,
and it shows numbers and reasons without the files' names: a program may hand on what it reads, and some of the files may
be marked private. `--list-to` needs a terminal, too.
There is no option that answers for you. `--list-to <new file>` writes the whole list to a file only you can read.

## An example

A made-up drive:

```text
Drive main, device ann.7f20 (Ann), 2026-05-04 10:12:00.000 +02:00 to 2026-05-04 10:14:31.999 +02:00 (Europe/Warsaw).
Its events there: 6 to 171.

Comes back: 285 files and folders.
  Deleted: 133, 13 folders of them
    /: Photos
    Photos/: 2023, 2024, 2025, cover.jpg
    Photos/2024/: lake-01.jpg, lake-02.jpg, lake-03.jpg, lake-04.jpg and 36 more
    and 11 more folders (--list-to <file> writes the whole list)
  Emptied: 128
    Notes/: April.md, Bicycle.md, Birthdays.md, Books.md and 124 more
  Set back to an earlier version: 24
    Recipes/: Apple cake.md, Barszcz.md, Bread.md, Curry.md and 20 more

Left alone: 3.
    Lists/packing.md: something newer has its name: Packing.md
    Notes/Garden.md: changed afterwards by Ben on ben.51aa, 2026-05-04 11:02:09
    Notes/Letters.md: moved or renamed afterwards by Ben on ben.51aa, 2026-05-04 11:05:40
    Give the newer one another name and run the same command again, and the old one comes back beside it.

Not undone, for this takes back no such change:
  Moved or renamed: 1
    Lists/: shopping-old.md
  Created: 1
    Lists/: new.md

Undo what device ann.7f20 (Ann) did to drive main: 133 deletions, 128 emptied files and 24 files set back to an earlier version?
Type yes to do it; anything else changes nothing:
```

## What comes back

- Files and folders the device **deleted**, with their folders. Also a file that it made and deleted in that time; the
  preview names those.
- Files it **emptied**.
- Files it **set back to an earlier version**, where the version it replaced came from another device.

## What does not

- **Anything changed afterwards**, by anybody, also by the same device: edited, moved, renamed, or made anew at the same
  place, in upper or lower case. It is left alone and named. This is checked again right before each step.
- **Moves, new files and ordinary edits** in that time. They are only shown.
- A device that set back **its own** version: that was probably somebody's wish. It is only shown.
- What other devices did in the same time, and what the device did to other drives.
- A file that has **a change waiting on this computer** to be sent. keeper's own waiting files and drafts on the same
  computer are looked at too; other changes that keeper has not sent yet are not seen, and the preview says so.
- A file whose folder was moved or renamed after you saw the list. Run the command again to see its new place.
- A file whose earlier content the server has already removed. If it was also deleted, it comes back without that content
  and is listed as back only in part.
- What the server does not let you change.

A note that is marked as its person's own words loses that mark when it gets other bytes. The preview says how many.

## If it stops half way

Run the same command again. It reads what is back already, goes on with the rest and does nothing twice. That holds when
it was killed, when the computer went off, and when the server was away. If you used `--list-to`, leave it out or name a
new file.

Nothing else is sent: files and edits that wait on this computer stay waiting. Undoing is a change like any other, so it
stands in the history and can be undone.

A drive that was itself deleted cannot be named, so this command cannot bring it back.

| Exit code | Meaning |
| --- | --- |
| 0 | Everything is back |
| 5 | Everything is back but what was left alone, whole or in part |
| 1 | Something is still open; the same command goes on |
| 4 | Nothing was changed: no terminal, or no `yes` |
| 2 | The command is not right, or the server allows you none of it |
