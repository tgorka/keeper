---
id: D-117
title: "A person's own server may transcribe a drive its owner switched on"
date: "2026-12-25"
status: decided
story: "transcripts and people, 1.1"
amends: ["D-29", "D-73"]
---

# D-117: A person's own server may transcribe a drive its owner switched on

D-29 keeps transcription on the Mac and refuses a server and a NAS. The owner asked for it on a server of their own in their own words, read
where they wrote them:

- 2026-12-25, 12:57 PT: "zeby nixi robilo jako taski translacje i dopasowywanie osob [...] zeby ten translacyjny task chodzil nie tylko po
  recordings [...] innych video audio wgranych ktore jeszcze nie maja". *Translacje* is read as transcripts.
- 14:26 PT, to the plan with its limits: "transkrypcje jak polecasz".
- 14:31 PT, to a trial on three recordings: "nagrania tak".

**How far that goes.** The machine is the one they named, a container on the server they run themselves. The recordings are those of their own
personal drive: talks, films of their own and files of work, then courses; audiobooks and music never. A drive shared with others is not
part of it and needs a decision of its own. The trial comes first, and the switch is theirs.

- **What changes:** a computer without a window, which the drive's owner runs, may hear the drive's audio and video and add the transcript. It
  is off for every drive until its owner switches it on there.
- **What stays:** no audio, picture, transcript or voice goes to anybody else's machine or model. There is no cloud engine and no fallback to
  one. The computer reads from and writes to the same agents server the drive already syncs with, so there is no new destination for it.
- **What opens a media file has no network.** One program holds the token and moves the files. Another hears them, with models whose checksums it
  was given, and can reach nothing.
- **The same text.** Both computers take the same steps (`keeper_recordings::transcription::hear`) and write the same `transcript.json` and
  `transcript.md`. They differ in the engine, and `engine` in the file names it.
- **It adds and never replaces.** A recording that has a transcript, or had one a person deleted, is left alone.
- **It names nobody at all.** Whom the Mac would name, the owner included, it puts first among the candidates and leaves the speaker a number.
  Only a person's confirmation writes a name and a sample, as before. A vector is compared only with vectors of the same model.
- **One computer a drive** (D-73): whoever switches the server on for a drive turns the Mac's own switch for it off. The server cannot read
  that word, which is the person's own setting. Should both hear one recording, the server looks again before it adds and leaves what is there.
- **Refused:** the owner's own device identity on that server, which could change every file; an engine inside `keeperd`, where a broken
  media file would meet the person's session.
- **Open:** consent and the law on voice prints of others (DW-342).
- **Status / owner:** decided by the owner on 2026-12-25; the owner.
