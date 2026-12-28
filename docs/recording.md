# Screen recording

(On Linux keeper records audio, not the screen:
[what works where](#what-works-where), [On Linux: audio only](#on-linux-audio-only).)

keeper records your screen to a folder on this Mac. **Nothing uploads** — the
recording feature adds zero network destinations (verified by an automated
egress-diff gate in CI) and writes only where you point it. The one thing it
can report is a count, with optional diagnostics turned on: that a recording
lost its microphone, and why — removed, stalled or silent — never the device
name, a message or anything recorded (`docs/observability.md`).
A finished recording can be transcribed, **on this Mac only**: no audio or text
leaves it for that (see *Transcription* below, and `docs/transcription.md`).

## What it records

- **Screen** — the whole main display, a chosen display, or a single
  application (app-scoped capture records only that app's windows, and its
  audio scoping follows).
- **System audio** — the audio the recorded content plays, as its own track.
  keeper's own notification sounds are excluded from the recording.
- **Microphone** — your voice, recorded as its **own separate track** (never
  premixed with system audio; editors can separate them, stock players play
  them together). Pick a device or use the system default input.
- **Webcam** (optional) — your camera, recorded to a **separate file**
  (`camera-####.mov`), synced to the screen segments by a shared clock. When
  the microphone is on, the camera file also carries the mic as its **own
  separate track** (never premixed), so a webcam clip is self-contained.
- **Audio only** — pick "Audio only (no video)" as the source to record just
  system audio and/or the microphone into `audio-####.m4a` segments.

## What works where

| | Mac (macOS 13 or later) | Linux |
| --- | --- | --- |
| Screen, one application, camera | yes | no |
| Microphone, and the computer's own sound | yes, two tracks | yes, mixed into one |
| Audio only, from the river map's Recordings place | yes | yes |
| Pause and go on | no: `keeper-rec` has no pause yet | yes |
| Files of an audio recording | `audio-####.m4a` (AAC) | the same, or `.ogg` (Opus) with no AAC encoder |
| Next segment with no gap, disk guard, recovery after a crash, `manifest.json` | yes | the same ones |
| Transcription | yes | no |

`capabilities.recording` says *screen* recording and stays off on Linux: there is
no Recording view and no recording hotkey there.

## On Linux: audio only

From the river map's **Recordings** place: choose the drive that keeps it (those of
the stone; one that can take none is listed with the reason, and the one recorded
into last is chosen when it stands there), the microphone when there are several,
whether the computer's sound is recorded too, a title if you like, then *Start*.
The session folder is what a Mac writes: same template, same manifest, same
numbering, so a recording made here opens there.

- **Pause** closes the segment that is being recorded: it is on disk before the
  button answers. **Go on** opens the next one in the same session. A pause has no
  limit; the disk guard goes on watching. *Finish and save* works from a pause too.
- **The clock is what is recorded**, never how long ago you started
  (`RecordingStatusVm.clock`): the closed segments' lengths and the present run.
  The manifest says the same: each segment's `ptsStart` and `ptsEnd` are seconds
  since the session began, so their lengths add up to the recording and the gaps
  between them are the pauses.
- **A microphone that goes away** ends its segment, and the recording goes on from
  the default one with a warning. With none left it is paused, and *Go on* picks up
  whatever microphone is there by then. One that is still listed and sends nothing
  for three seconds, or whose sound server does not answer, counts as gone too. A
  pause nobody asked for is always notified. One that sends only zeros is not gone:
  [it is said out loud](#when-the-microphone-sends-no-sound). The computer's sound that goes away twice
  in ten seconds is given up; the microphone goes on alone.
- **A disk that fills up** (or any write that fails) ends the recording as failed, and
  what was written until then is kept: the file is judged by the rule for a crash. A
  finished segment that cannot take its name stays under its `.partial` one, and the
  message names it.
- **A computer that sleeps** records nothing meanwhile, and the clock leaves it out.
- **A stop by the system** (a signal, keeper's background service stopping, a session
  that ends) finishes the recording as *Finish and save* does and asks nobody
  (`docs/linux.md`). A person who quits keeper while it records is asked first.
- **A file whose writer does not stop** within that time is left as it is, with the
  manifest, and the next start of keeper finishes both. It finds every unfinished
  recording by its own folder, also where another one is recorded into by then
  (`unfinished-recordings/` in keeper's data directory lists them). A recorder that is a
  program of its own, as on a Mac, may outlive keeper: it holds a lock there as long as it
  lives, and its recording is finished once it is gone, in the same run. One without a lock
  (an older keeper's on a Mac, or where the lock could not be made) is left until none of
  its files has changed for ten minutes.
- **A start that does not come to record**, because it was stopped, nothing could be
  opened, or no sound came (four seconds on Linux, fifteen on a Mac), leaves nothing:
  keeper answers that it did not begin, and takes back its folder and its id. A note's
  block that asked for it stays as it was.
- **On a Mac the system's question about the microphone** comes before there is a
  recording, whichever way it was started (a view, a note, the menu bar, a hotkey), so
  nobody has to answer it in those fifteen seconds. After a no the microphone is taken out
  of the session, which goes on with the rest and says so ("without your microphone").
  Where nothing else was to be recorded, nothing begins.
- **A recording is finished only whole**, at its ordinary end too: its folder and every
  segment in it was read, and each file with a `.partial` name was given its own name or
  found to hold nothing. Only names exactly as the recorder gives them count. Where one does
  not read, cannot be renamed, or two could be the same segment, the recording stays
  unfinished with what it has, and keeper tries again a minute later and at the next four
  starts, then once a week. A folder that is not there (a drive that is away) is looked for
  for ninety days.
- **A crash** (or a kill) costs the last two or three seconds: every segment is
  written through under its `.partial` name with its index renewed every two
  seconds, and the next start or launch finishes it or, if it holds no sound yet,
  removes it. The session then reads `recovered`, as on a Mac.
- **What it needs**: PipeWire with its PulseAudio service, or PulseAudio; and
  GStreamer with its base and good plugins and an AAC encoder (libav's, or
  `fdkaacenc`). With no AAC encoder it writes Opus. The Nix package brings all of
  it (`docs/linux.md`). What is missing is said in one sentence where *New
  recording* would be. Nothing asks for permission: whoever runs keeper may use the
  microphone.
- **How loud it is** comes with the clock (`level`, 0 to 1): even steps of loudness from
  the room at its quietest to full scale, so silence is near 0 and speech around the
  middle, also with a microphone turned up until it hisses.
- **A recording stays where it was made.** When another drive becomes the destination, the
  earlier ones are listed, played (from their notes too), renamed and removed where they
  are, in the default plain folder (`~/Videos/keeper`) as in a drive. A plain folder
  chosen by hand in Settings is followed only while it is the destination.
- Some laptop microphones (asteria's Realtek codec) give about 0.7 seconds of saturated
  signal when they wake up; keeper records what the device gives and removes nothing.

## What is on when you open it

All three capture sources start **on** — system audio, the microphone (system
default input) and the camera (system default camera) — and echo cancellation
starts **off**. Whatever you change is remembered: the answers live in this
machine's settings table as `recording.system_audio`, `recording.microphone` and
`recording.camera`, so a source you turn off stays off through the next launch,
and through the relaunch an update performs. Which microphone and which camera
is deliberately *not* remembered — a device id for hardware that is not plugged
in today would only be reconciled back to the system default anyway.

Owner decision, 2026-09-13. Before it, the microphone and the camera were off on
every launch and nothing was written down, on the reasoning that off-by-default
is what makes the permission story lazy (FR-67, AD-36). The half of that story
that still holds is the one that matters: **keeper never asks the OS for the
microphone or the camera from a rendered view.** The prompt happens when you
enable a source by hand, or when you press the permission row's own *Request
permission*. The cost of the new default is named where it lands: on a Mac that
has never granted Microphone or Camera access, Start is disabled and says which
permission is blocking it (see [Permissions](#permissions)) — grant it there, or
turn that source off once and it will stay off.

Two things to know about what "on" means:

- **An audio-only recording never records the camera.** Picking "Audio only (no
  video)" as the source drops the camera leg however the Camera switch is set —
  the card says so, the manifest records `camera: false`, and no camera file is
  written. The switch stays on for your next screen recording.
- **A pinned key wins.** These three are ordinary settings keys, so a
  `keeper.toml` / `config.json` layer can pin one (`"recording.camera" = false`).
  When it does, the switch takes the effective answer straight back — it will
  refuse to move rather than promise a session that will not happen.

## When the microphone goes away mid-recording

The microphone a session opened is the one it records — the system default
input *at Start* when you did not pick one. If that device disappears (AirPods
put back in their case, a USB mic unplugged) or simply stops sending sound,
keeper notices within about two seconds, fills the gap with silence so the
track stays in sync with the video, and carries on from whatever the system
default input is now. The recording shows the warning *microphone stopped
sending sound — using system default input* (or *…disconnected…*), and
`keeper.log` names both devices ([observability](observability.md)).

This was not always so. On macOS 15 and later the microphone rides
ScreenCaptureKit's stream, and when the device it was bound to vanishes the
stream's microphone goes quiet for good without an error or a disconnect
notice — measured on macOS 27 by destroying the default input mid-session.
Before the watchdog, the rest of that recording had no microphone at all and
nothing said so.

## When the microphone sends no sound

A microphone that delivers nothing but exact zeros records nobody: a laptop's own
one while the lid is closed, a muted input, input volume at zero, or a virtual
audio device that became the system default. A real microphone in a quiet room
still hisses and never produces exact digital silence, so a quiet room raises no
alarm. In December 2026 two talks were recorded that way, 115 and 30 minutes
long, after one notification and an amber line that nobody saw. So keeper says it
loudly, and says it again:

- **When.** Three seconds after the start, for a microphone that has given no
  sound at all since it was opened; six on Bluetooth, which sends zeros while it
  connects. A laptop's own microphone whose lid is closed, before the start or in
  the middle, is said after half a second. One that was heard before is waited for
  longer, eight seconds. Twenty where something takes the noise out of the voice,
  because that may send exact zeros until somebody speaks and between two
  sentences: with echo cancellation, for a microphone that is a program on Linux
  (RNNoise, Easy Effects), and for any on Linux that was heard before. A
  microphone that went away and that no other one took the place of counts as
  silent too.
- **A microphone is learned.** Once you have pressed *Record without microphone*
  and it is heard again, or the second time that a silence ends, it is waited for
  twice as long as that silence was, up to two minutes: a noise gate, or somebody
  who mutes themselves while others speak, is no reason to call them at every
  pause. The first silence teaches nothing, since you may have mended it. Nor does
  the lid, which is always said at once.
- **How.** A sound, a notification, the menu bar (another glyph, with *Microphone
  silent* beside it) and a red block in the recording's banner. macOS may keep
  notifications back while the screen is recorded, so the notification is never
  all there is. `keeper-rec` plays the sound itself: what its own process plays is
  the one thing left out of the computer's sound, so the alarm is not in the
  recording. On Linux nothing plays, because it would be recorded.
- **Again every two minutes**, until the microphone is heard, or you press
  **Record without microphone** in the banner, on the map or in the menu bar. Then
  the banner goes back to an amber line, and it is quiet until the microphone was
  heard and is lost again, over a pause too. Heard is half a second of sound, in
  one or in single words: a click ends nothing.
- **No sound at all.** When the computer has played nothing since either, or is
  not recorded, it says *No sound is being recorded*. Once the computer plays, the
  banner and the menu bar say that only the voice is missing, and call nobody
  for it.
- **Before the start.** With the lid closed and the laptop's own microphone
  chosen, or being the system default, the Recording view says so under the
  picker, and *Start* and *Restart* ask first, there and in a note: open the lid,
  choose another microphone, or record without one. The question sees the lid
  open. On the map the choices before *Start* say it. A headset in the headphone
  jack is not the laptop's own microphone. A start from the menu bar or by a
  hotkey is not held up by a question nobody may see: it records, and the alarm
  comes at once.
- **Afterwards.** The finished recording says for how long the microphone sent no
  sound, on its card and in its manifest (`microphoneSilentSeconds`): from the
  first zero of each silence that was said, and of any that lasted twenty
  seconds. It is written once, at the end, like the rest of the manifest: a
  recording that keeper itself did not live to close does not say it.

keeper never changes the microphone on its own, and a recording keeps the one it
began with: choosing another in System Settings helps the next one, so the way
out is to open the lid or to stop and start again. In the log it is `micSilent`
or `nothingHeard`; what changes of it, and its end, are written there too.

## Audio processing

**Echo cancellation** (**off by default**, under the microphone picker) stops the
microphone from re-recording what your speakers are playing. Without it, a
session recorded on speakers carries the far end twice — once clean in the
system-audio track and once, a few milliseconds late and coloured by the room,
in your microphone track. That is what the reverb on speaker recordings is.
Headphones remove the problem entirely; this switch is for when you cannot use
them.

It runs your microphone through macOS's own voice-processing unit, whose echo
reference is the **output device's** mix — so it removes audio that *other*
apps play, not just keeper's (keeper plays nothing into the recording). Measured
on an Apple-silicon Mac with the built-in speakers and mic: the far end drops
about **24 dB** out of the microphone track. It works.

It is nevertheless **opt-in**, because it is not free — read the costs below and
decide per setup. The reverb only happens on speakers, so the first answer is
headphones, and this switch is the second.

The honest costs, all of them:

- The **microphone track becomes mono**. The canceller is a mono, voice-band
  processor; there is no stereo output to be had. System audio is untouched and
  stays stereo — the two tracks are still never premixed.
- **Voice-band noise suppression comes with it** and cannot be turned off
  separately. Automatic gain control *is* turned off — a recorder must not ride
  your voice level up and down under the far end.
- **Your own voice can come out quieter, and loud speakers make it worse.** A
  canceller subtracts what it can estimate and then suppresses whatever is left,
  and that second stage cannot tell leftover echo from you talking at the same
  moment as the far end. With automatic gain control deliberately off there is
  nothing adding the level back, so on loud speakers the effect is a voice that
  ducks under the far end. If a recording sounds too quiet rather than too
  echoey, that is this — turn the switch off for that session, or use headphones
  and leave it off, which removes the echo path entirely.
- The microphone is captured at the **device's native sample rate** when the
  unit declines to convert; the written track is AAC either way.
- **Aggregate input devices are not supported** — the unit builds its own
  private aggregate and cannot span another one. keeper falls back to the plain
  microphone and says so.
- **The echo reference does not follow a mid-session output change.** Swap to
  AirPods while recording and keeper warns once rather than re-initializing (a
  re-init would cut the microphone track); the cancellation keeps using the
  output it started with.

Every failure degrades to the ordinary microphone path with a warning — never a
failed, silent, or half-written recording. The switch is read at Start, so
changes apply to the **next Recording Session**, and it cannot be changed while
a recording is running.

## Where recordings go

Each Recording Session creates one folder inside your chosen destination
(default `~/Movies/keeper`), at a path the **path template** renders — so the
tree normally nests:

```
~/Movies/keeper/                     # your chosen destination
  2026/                              # the default template nests by year
    2026-08-06 1536/                 # an untitled session
    2026-08-06 1536 standup/         # the same minute, titled "Standup"
      manifest.json    # capture target, devices, ledger, status, session id
      screen-0000.mov  # H.264 + AAC (+ mic AAC) — plays anywhere
      screen-0001.mov
      camera-0000.mov  # only when the webcam is on
```

**Settings → Recording** holds that template; its default is
`{yyyy}/{yyyy}-{mm}-{dd} {HH}{MM} {slug}`, which is why the year folder is
there. keeper reads the clock **once** at Start and renders the template with
the same renderer the settings card's preview uses, so the path the preview
shows is the path a Start creates — byte for byte, because there is no second
implementation to drift. The preview is also the entire manual instead of a
token table: type a template and the card prints the absolute path the next
recording would use, or the reason it refuses that template, before anything
is saved. A stored template that is blank or no longer parses degrades to the
default on read, so a Start never fails over one.

Intermediate folders (`2026/`) are created on demand; the session folder
itself is only ever **created**, never adopted. When the rendered path is
already taken — two Starts inside the same minute — keeper retries with the
next collision ordinal (` (2)`, ` (3)`, …), which lands where the template put
`{seq}` or on the end of the last folder when the template does not mention
it. Only that last folder is ever renamed, so a retry is always a sibling and
never renames a year folder that holds other recordings.

Long recordings rotate into new segments at the configured **segment size**
(default 500 MB) or **duration cap** (default 30 minutes) — the handover is
gapless (the boundary is exactly one frame period, asserted by an automated
CI gate against the manifest's capture-clock bounds). Segments are fragmented
QuickTime files: a crash or power loss costs at most the last ~4 seconds, and
an interrupted session is salvaged on the next launch ("A recording was
interrupted" — with **Reveal in Finder**). That startup scan walks the whole
destination tree rather than only its immediate children, so a session nested
under `2026/` is found; it stops eight levels down and never descends into a
folder that is itself a session.

Recordings that end cleanly show "Saved N segments" with the session path.

Before Start you can optionally describe the **next session** — title (which
feeds the template's `{slug}` and `{title}`), participants, a program/session
note, comma-separated tags, and free-form name/value fields. Everything lands
in `manifest.json` only (local, zero egress), together with wall-clock
start/end times.

Every session also carries an identity of its own, in that same `meta` block:
`sessionId`, the device's ULID joined to a freshly minted one —
`01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDKP7WQ8F3M2T5V6X9YB0AC`. Both halves are
Crockford ULIDs, so splitting on the single `-` recovers the device that made
the recording (the same device id keeper's sync uses). It is minted at Start
and never changes afterwards: the folder name is a label, and a label can move
while the identity stays put.

The manifest still holds **no absolute path**: `segments[].file` is a bare
basename resolved against the folder the manifest sits in, and `session` is
that folder's own basename. A session folder stays self-contained: copy or
move it anywhere and it still describes itself.

## Recording into a synced folder

A recording destination does not have to be a plain folder. Any folder keeper
already syncs can hold recordings, and then the Recording pane offers it as a
destination — so a finished segment is already on the drive, with no copy step
and no second place to look.

Flagging it is one switch, in the same place as the notes one and worded the
same way: Settings → Sync → a folder → *This folder holds recordings*. keeper
puts them in a subfolder of that folder (`recordings/` by default) and syncs
them with everything else there. There is no destination registry, no import
and nothing else to configure — a synced folder holds recordings or it does
not.

The subfolder is yours to change, and it may be nested as deep as you like
(`40-media/recordings`). keeper refuses rather than corrects: a subfolder that
is empty, absolute, escapes the folder, or overlaps that folder's notes vault is
rejected on save with the reason, because one folder cannot be both a vault and
a recordings root without the notes indexer walking your video. Turning the
switch off removes the flag and nothing else — no file moves, and a destination
pointing at that folder falls back to the plain folder above.

A recording that falls back says so from its first moment, in its banner and by a
notification, with the folder it goes into. As keeper starts, a moment passes
until it knows its drives. A recording begun just then, by a hotkey or from the
menu bar, waits up to three seconds for them. If they are still not known, as
when the agents server is out of reach, it records into the plain folder and says
that too: a recording that begins is worth more than one that does not. Changing
another recording setting meanwhile never changes where recordings go.

A drive brings what other computers record into it, unfinished sessions among
them. keeper finishes after a crash only the sessions this computer began. If
keeper's own data is made anew here, it is another computer to itself, and what
it left unfinished before stays so.

### The whole path, in one card

You do not have to go to Settings → Sync to change the subfolder. The Recording
pane's Destination card shows both halves of the path a session takes and lets
you set either:

| | *Recordings subfolder* | *Session folder* |
|---|---|---|
| where it lives | the sync profile, in `sync.db` | `recording.path_template`, this machine's settings |
| who else sees it | every machine syncing that folder | nobody — this Mac only |
| may be nested | yes | yes |

They stay two fields on purpose. The first has to be identical on every machine
syncing the folder, or the second machine records somewhere else; the second is
a per-machine preference and cannot be. The card says which is which rather than
merging them into one box that could only be right on one machine.

**Changing the subfolder moves no files.** Sessions already recorded under the
old one stay exactly where they are: they drop out of the recordings browser at
the next archive rebuild, and the `![[recordings/…]]` embeds in note stubs written
before Epic 88 stop resolving (a stub's `keeper-media` block names the session by
its identity, and plays wherever the index finds it). The card says so before you
save, not after. Move them yourself first if you want to keep them listed.

### A recording made on another device

The river map's **Recordings** stone lists the recordings of every drive on this device, newest first, also
those whose files are not here: the drive's rows name them (D-61). One whose sound is not here says *On the
server* and has nothing to play. One that another program made and whose `recording.json` is not here either is
called by its folder's name. A drive that could not be read is named above the list. The Recordings view
and its search know only what is on this disk (*Every synced folder that holds recordings is indexed*, below).

Where something says what kind of recording one is, the stone and the recordings browser offer **All**,
**Conversations**, **Monologues**, **Self** and **Hide silence**. It is said by a tag `recording/<kind>` on the
node of the recording's folder or of its sound, which a person sets or keeper-hq's `recording.classify` does.
Rust reads the kinds from the drives' rows and filters before it cuts a page, so the newest of a kind are listed
however many others are newer. A recording nobody has sorted is of no kind: it is in **All** and stays where
silence is hidden. **Hide silence** hides those with no word in their transcript, which may still hold sounds,
unless another tag of theirs says that somebody speaks. A drive that cannot be read says so beside the list.

### A recording made by another program

Any program may put a recording into a drive. It needs no part of keeper, only one folder below the drive's
recordings folder with an audio file and a `recording.json` (D-66):

```
<recordings folder>/<yyyy>/<yyyy-mm-dd HHMM> <source>/     with " (2)" and up when the name is taken
  audio.mp3
  recording.json      written last
```

```json
{
  "schema": "keeper.recording.v1",
  "source": "omi",
  "source_id": "0192f0c4-6b1e-7d2a-9c3b-5e8f1a2b3c4d",
  "revision": 1,
  "audio": "audio.mp3",
  "recorded_at": "2026-10-20T14:03:07.480+02:00",
  "ended_at": "2026-10-20T14:41:55.120+02:00",
  "duration_ms": 2327640,
  "time_quality": "good",
  "device": { "name": "Omi", "model": "Omi CV 1" },
  "overlaps": []
}
```

| key | meaning |
|---|---|
| `schema` | `keeper.recording.v1`; any other value is no recording |
| `source` | who made it, a word of the program's own, shown as it stands |
| `source_id` | with `source` the recording's identity; the folder's name is a label and may change |
| `revision` | a whole number that rises when the source corrects the same recording |
| `audio` | the name of the file in this folder: one plain name, of a type that keeper's table of media types calls audio |
| `recorded_at`, `ended_at` | RFC 3339 with an offset: the truth about when it was heard |
| `duration_ms` | how long the audio is |
| `time_quality` | `good` or `corrected`; `uncertain`, or any other word, is shown as *time uncertain* |
| `device` | `name`, else `model`, is shown |
| `overlaps` | `source_id`s of recordings that hold part of the same minutes; keeper does not use it yet |
| `title` | keeper's own: what a person called it |

- **A folder without `recording.json` is no recording yet**, so it is written last, and written anew after the audio
  when a revision changes both. A folder whose name begins with a dot is passed over: build it under such a name and
  rename it.
- **Time, length, device and source come from the document alone**, never from the files' dates or the folder's name,
  and the time is shown in the reader's own zone.
- **One identity is one recording.** Of two folders with one `source` and `source_id` the higher `revision` counts,
  and of one revision the document that changed last, on this disk for the index and in the drive for the stone. The
  log names both. Removing one of the two leaves the other, which is then the one listed.
- **Until the audio is on this device** the recording says *On the server*, has nothing to play and cannot be removed
  here, since its audio would stay in the drive. In a plain folder, where there is no server, a document without its
  audio is no recording.
- A key keeper does not know is passed over, and kept when keeper writes a title. Every text is cut at 256 bytes, and a
  document over 1 MiB is none.
- A folder with a `manifest.json` is keeper's own recording and is never read by this rule. keeper writes no
  `manifest.json` into another program's folder.

It is listed, searched (by its title, source and device), played, transcribed and removed as any other
recording. One Mac of yours can also transcribe it by itself once it arrives; `transcript.json` and
`transcript.md` are then written beside its audio (`docs/transcription.md` § *Recordings that arrive*).

A program that takes its recording back removes its own two files. The Mac that wrote the transcript then
removes that too, if nobody changed it and nothing else is in the folder.

### Every synced folder that holds recordings is indexed

The recordings browser and its search read an index (`archive.db`) that keeper
rebuilds from the session folders themselves, at startup, whenever a synced
folder is added, removed, paused, resumed or edited or the destination is
saved, as soon as keeper knows its drives after a start, and **once a day** on
its own. Every synced folder that declares a recordings subfolder is walked —
not only the one recordings land in today — so a second folder's meetings are
searchable and each session is listed under the folder it is actually in.

The daily pass is what catches what keeper did not see happen: a session moved
by hand, a copy that arrived by pull, a drive plugged in after keeper started.
It runs a day after the last rebuild of every folder finished (the startup one
counts, so a launch never walks twice); a Mac that was asleep through the day
runs it on the first tick after it wakes. The Recordings pane re-reads its list
whenever a rebuild lands, and its header ⋯ → **Reconcile now** runs the same
pass at once. The time of the last one is `recordings.last_reconcile_ms`
(keeper's own record, not a setting you can put in a file); a refresh that
found no recordings folder to walk, or could not rebuild one of them, is not
recorded as one.

The index follows the folders, not the other way round. A session you move by
hand from one recordings root into another is re-homed on the next rebuild:
one entry, under the folder it now sits in, and its durability is what *that*
folder's repository says about it — `local` until that folder has committed
it, whatever the old folder had already pushed. A session you *copy* into a
second root, with the first copy still there, is listed once, under the copy
whose `manifest.json` changed last (the one something last worked on — a
recording, a recovery, a retitle); two copies changed at the same instant go
to the folder whose path sorts first. The choice depends on the two copies
alone, never on which folder happened to be walked first, so the entry does
not jump between them from one rebuild to the next, and the log names both,
with both times. A session whose folder is gone from every root
drops out of the browser and the search. A folder keeper cannot read whole —
a drive that is unplugged, a paused folder — is left exactly as it was:
nothing is forgotten because keeper could not look, and a folder that is
there but suddenly shows no session at all (a stale mountpoint, a subfolder
that has not synced yet) is not believed either.

Plainly, what triggers a rebuild and what each change does to the index:

- A `[folder.recordings]` block that arrives by pull or by hand edit is
  picked up at the next save in Settings → Sync, the next start of keeper or
  the next daily pass, not the moment it lands.
- A drive plugged in after keeper started is indexed at the next save, start
  or daily pass, for the same reason — or now, with **Reconcile now**.
- Removing a synced folder removes its recordings from the index — keeper no
  longer knows that folder, so it cannot list what is in it. Pausing one does
  not: a paused folder's recordings stay listed as they were, waiting for it.
- On a machine without `git` there is no repository to ask, so every session
  in a synced folder reads `local` — which is exactly what is true there.
- On tgdrive and neuradrive (D-45, story 120.4) there is no repository: a segment's durability is
  what the drive's manifest says — `pushed` when the drive's live entry at its path holds its
  bytes, `committed` while a change naming those bytes waits to be sent, else `local`
  (`keeper-files`' `path_durability`), with or without `git` on the machine.
- A rebuild waits for a recording in progress. A change made while a session
  records — or the daily pass, or **Reconcile now** (the pane says it is
  waiting) — is remembered and the rebuild runs the moment the session ends; a
  rebuild already under way leaves the live session's folder alone.

Recordings never live at the profile root, and that is not an oversight: eight
places depend on the root being a non-empty folder disjoint from the notes
vault, two of them safety arguments rather than conveniences (the
`keeper-recording://` sandbox's non-overlap proof, and the commit gate that
skips tier-2 checks for recordings and would otherwise apply to every file in
the folder, notes included).

### When the synced folder is on a drive you unplug

A synced folder marked as removable media — a pendrive, an external SSD — is a
destination like any other, and the Destination card says so before you press
Record: it names the drive and, when the drive is not plugged in, says that
too. You find out from the card, not from a failed recording.

With the drive out, pressing Record is **refused**, and the refusal names the
drive (`merope is not attached`) rather than reporting a filesystem error about
a path. Nothing is created anywhere: keeper does not quietly record into the
plain folder instead, because a recording that lands somewhere other than where
the card said is worse than one that does not start. Plug the drive back in and
the next recording simply works — there is nothing to re-choose, clear or
restart.

keeper recognises the drive by the marker it wrote at the drive's root, not by
the mount path, so a stick that comes back on a different mount point is still
the same drive. If a *different* volume is mounted where yours belongs, that is
refused too, with its own sentence — adopting it would sync a stranger's disk.

## Removing a recording

*Remove recording…* — in a note widget's ⋯ (the note itself, not Preview or
the Files preview) and in a Recordings row's ⋯ — deletes a finished session
after a confirmation that names its folder, its size and file count, the notes
whose widget goes with it, and what is left once it is gone. That last
sentence follows the recording's durability in the index: only a recording
that reached the drive's remote (`pushed`, `verified`) is "deleted from
*drive* on every device. The drive's history still has it."; one committed
here but not pushed "has not left this device yet — removing it deletes the only
copy"; one not even committed "has not reached *drive*'s history yet —
removing it deletes the only copy". A plain folder on this Mac is "the only
place it is". keeper deletes; it does not move the folder to a trash.

- **What goes.** The whole session folder — segments, audio, `manifest.json`,
  `transcript.json`/`.md`, `events.log` — found through the recordings index
  under a recordings root keeper follows now. Refused outside one, for a root
  itself, for a stored path with an empty, `.` or `..` component (refused, not
  dropped), when — every symlink resolved on both sides — the folder is not
  inside its root, and when neither a `manifest.json` nor another program's
  `recording.json` in it names this session (a stale row never aims a deletion
  at whatever now sits at its path).
  The index row, its segments and its search entry go too, before the command
  answers, so the Recordings pane's re-read no longer lists it.
- **The drive.** Before deleting, keeper declares the folder to the sync
  engine as its own deletion (`Engine::declare_deletions`), so the removable
  drive's mass-deletion guard — which refuses a change set deleting more than
  half a removable profile's index as a drive pulled mid-walk — does not
  count it: a recordings stick holding one or two sessions can lose one. Every
  other deletion still counts, and the declaration is spent by the commit that
  records it (it lives in this process only). A sync pass is then asked for;
  the deletion reaches other devices with it.
- **Refused** while the session records or is being finished (its folder is in
  the live set, under any spelling, and the removal holds that claim until the
  folder is gone), and while a transcription job targets it. A transcription
  queued after the recording stopped whose folder is gone by the time it runs
  ends quietly (cancelled, logged), not as a failed job.
- **The notes.** Every note in an open vault whose `session` is the removed
  one loses `session`, `recording` and `files` (through the open-editor-safe
  frontmatter amendment). A `keeper-media` block naming it — with the
  `> [!transcript]` words under it — is removed on disk in a note nobody has
  open. keeper never edits the body of a note open in an editor: it emits
  `keeper://recording-removed { sessionId }`, and the webview takes the blocks
  out of every open note's buffer, whichever view it is in (Note, Source or
  Preview) — Rust composes the body without them
  (`media_block_without_session`), the buffer takes it, and the note saves as
  ⌘S does. A note that could not be changed is listed in the dialog after the
  removal, with why, because it still names the recording.

## Transcription

On an Apple Silicon Mac with macOS 15 or later, with the models fetched (Settings
→ Transcription), keeper can turn a recording into a transcript with speakers.
It runs in keeper itself, on this Mac; nothing is sent anywhere (D-29,
`docs/egress.md` § *Transcription adds no egress*).

- **After recording.** When a session ends in a synced folder that **keeps
  voices** (Settings → Sync, *This folder keeps voices*) and **Transcribe after
  recording** is on — it is by default (`transcription.after_recording`) —
  keeper transcribes the session in the background. The switch sits in Settings
  → Transcription, and in the Recording pane when the destination keeps voices.
  Finishing the session never waits for it. A session that ended while keeper
  was quitting, or before the models arrived, is not picked up later by itself:
  use **Transcribe** on its folder in Files, offered once the session's audio
  segments are on this Mac (not LFS pointers or virtual files).
- **The microphone track is you.** With both system audio and the microphone
  on, the microphone is transcribed on its own and attributed to the person
  marked as *me* in the voices bank ("You" until one is marked); system audio is
  transcribed and split by speaker. The microphone is split by speaker too:
  when someone sits beside you, the voice that is *me* (or, with no *me* that
  matches, the one talking most) stays you and each other voice becomes a
  speaker of its own. A microphone line that repeats what the
  speakers played, mostly word for word and in order, is dropped as echo; a
  short reply over the far end is kept. A line heard on the microphone never
  moves to a voice from the call in a correction, or back. The camera's audio is
  ignored. keeper finds the microphone as the second audio track, the order
  `keeper-rec` writes.
- **Where transcripts land.** Beside the media, in the session folder:
  `transcript.json` (the source of truth) and `transcript.md` (re-rendered on
  every save). They sync with the folder like any other file. The transcript is
  its own file, and the session's note stub carries no word of it: its
  `keeper-media` block names the session, plays the recording at once, says
  "Not transcribed yet." until the transcript lands, and then shows its lines —
  the note itself is never rewritten (`docs/notes.md` § *Media in a note*).

The stub keeper writes when a recording ends is `# Title`, a blank line, and a
block naming the session by the identity its `session:` carries, with the keys
it could also say listed as comments — one player for the meeting, where stubs
before Epic 88 embedded each video. Those older stubs keep their embeds, and
stubs from before the comments keep their three-line block, until you choose
*Use the media player in recording notes…* in the notes options menu.

**A recording started from a note has that note, not a stub.** A note's
`record = "new"` block records like the Recording pane, from the same setup, and
its session's `manifest.json` carries `meta.linkedNote` — the vault and the
note's path in it, never an absolute path. The block names the session
(`session = "<id>"`) the moment the start answers, as an edit in the note's
editor, saved at once. While it records the note is tagged `recording` and
`recording/<host>`; when it stops (or, after a quit or a crash, when the
recovery pass salvages it), keeper removes this Mac's tag — and `recording`,
unless another Mac's is still there — and writes no stub while the note still
names the session, on disk or, while the note exists, in an open editor — a
failed session's too. keeper never edits the note's body for this, only its tags,
through a block amendment that is safe under an open editor. A note deleted,
or whose block was removed, gets the ordinary stub instead. Tags a crash left
are swept at launch, before each start and after each stop, whenever nothing
records on this Mac. Details in `docs/notes.md` § *Media in a note*.

Speakers are matched against the voices bank of the drive, and you correct
words and people in the transcript viewer. How that works, and where the models
come from, is in `docs/transcription.md`.

## Debug mode (Settings → About)

Off by default. While on, keeper writes:

- `~/Library/Logs/keeper/keeper.log` — app-level logs (errors, warnings,
  lifecycle), also visible in Console.app.
- `<session folder>/events.log` — one timestamped line per recording event,
  beside `manifest.json`.

The toggle applies live (no restart), and log writes are best-effort — they
never affect a running capture. For a bug report, zip the session folder:
media, manifest, and event log travel together.

## Settings files — `keeper.toml`, and `config.json` beneath it

Every setting keeper has is readable and writable as a file. Since epic 46 there is a stack of
TOML layers, and `config.json` sits at the bottom of it — still supported, still imported, but
**outranked by every `keeper.toml` layer**. The full layer order, the complete key list with each
key's scope, and which keys a shared file may not set, are in
[`settings-keys.md`](./settings-keys.md); this section covers only what a recording setup needs.

The shortest useful form, for development and scripted setups:

```
~/.keeper/keeper.toml                     # you, on every machine
~/.keeper/keeper.<hostname>.toml          # you, on this machine only
```

```toml
[settings]
"recording.codec" = "hevc"
"recording.fps" = 60
"recording.destination_dir" = "/Users/you/Movies/keeper-dev"
"debug.mode" = true
```

A value in a file **keeps** winning — it is resolved on every read, not imported once at boot, so
a UI toggle over a file-controlled setting does not quietly erase it. Settings that a file
currently owns are listed in Settings, with the file that owns them.

`recording.destination_dir` is an absolute path and so is machine-local: put it in the
`<hostname>` file, or a second machine will try to record into a folder it does not have.

Note the recordings **subfolder** is not here. It belongs to the synced folder rather than to this
machine, so it lives in that folder's own `.keeper/keeper.toml` under `[folder]` — which is why
both machines syncing a folder agree about where its recordings go.

### `config.json` (still supported, lowest precedence)

The older flat JSON file, imported over the settings table at every startup and beaten by any
TOML layer that names the same key:

```
~/Library/Application Support/keeper/config.json   (beside keeper.db)
```

Example:

```json
{
  "recording.codec": "hevc",
  "recording.scale_percent": 50,
  "recording.fps": 60,
  "recording.segment_mb": 250,
  "recording.duration_cap_minutes": 15,
  "recording.destination_dir": "/Users/you/Movies/keeper-dev",
  "recording.echo_cancellation": true,
  "debug.mode": true
}
```

Rules: one flat object; string, number, or boolean values only (booleans map
to the registry's `"1"`/`"0"` convention). Keys import verbatim into the
settings table, and the typed getters keep clamping/normalizing on read, so
an out-of-range hand-edit degrades to its documented default. A malformed
file is reported loudly in the app log and skipped — startup never aborts
over it.

Its ordering guarantee is unchanged and now shared: the whole settings stack
resolves before the debug-mode gate is seeded, so `"debug.mode": true` in
either file applies to that same boot.

The one thing that did change: **`config.json` no longer wins.** It is
imported into the settings table, and the table is what a `keeper.toml`
layer sits in front of — so a key named in both is answered by the TOML file.
A key named only here still works exactly as it always did. Settings lists
which keys a file currently owns and which file owns them, so you can see
this rather than deduce it.

Known recording keys: `recording.codec` (`h264` | `hevc`),
`recording.scale_percent` (`100` | `75` | `50` | `25`), `recording.fps`
(`30` | `60`), `recording.segment_mb` (100–5000),
`recording.duration_cap_minutes` (1–600), `recording.destination_dir`
(absolute path), `recording.path_template` (template string — one that does
not parse degrades to the default on read), `recording.echo_cancellation`
(bool, **default false** — only a stored `"1"`/`true` turns it on),
`recording.system_audio`, `recording.microphone`, `recording.camera` (bool,
**default true** each — a stored `"0"`/`false` is what turns a source off, and
anything else reads as the default), `debug.mode` (bool).

## Out of scope (honest verdicts)

- **AV1 encoding** — Apple Silicon has no AV1 hardware encoder and
  AVFoundation exposes no AV1 writer codec; H.264/HEVC are the options.
- **Per-app audio-output capture picker** — needs Core Audio process taps;
  deferred.
- **Hiding the macOS menu-bar capture indicator** — the pill is drawn and
  owned by macOS itself as a privacy affordance; no app can disable it.

## Permissions (macOS)

- **Screen & System Audio Recording** — required before Start. On modern
  macOS the system does **not** show a prompt for this permission: grant it
  manually under System Settings → Privacy & Security → Screen & System
  Audio Recording. macOS may require relaunching keeper after granting. On
  macOS 15 and later the system may ask you to **re-confirm this permission
  monthly** (keeper uses the non-picker ScreenCaptureKit path).
- **Microphone / Camera** — standard system prompts appear on first use, and
  each is needed only while that source is enabled.
- macOS shows its own **capture indicator** in the menu bar while recording —
  keeper never suppresses it.

## While recording

- The in-app banner and the **menu-bar (tray) icon** show the live state:
  elapsed time, current segment and its size, Stop, and Open folder. The tray
  stays present for the whole session, and quitting keeper finalizes the
  recording honestly first.
- Failures are **loud, never silent**: a tray error state, a native
  notification, and an in-app banner with the honest reason — already-written
  segments always survive.
- **Disk guard**: below 10 GB free you get a warning; below 2 GB the
  recording stops gracefully and finalizes so everything written stays
  playable.

## For developers (dev builds)

- **Linux:** `cargo nextest run -p keeper recorder_linux` records tones through the
  real pipeline, encoders and files, kills a recording and recovers it, and skips with
  a message where GStreamer's plugins are missing. Your own microphone, by hand:
  `KEEPER_TEST_ROOM=$(mktemp -d)/s cargo nextest run -p keeper recorder_linux::tests::this_room_by_hand --run-ignored all --no-capture`
  (`KEEPER_TEST_COMPUTER=1` adds the computer's sound,
  `KEEPER_TEST_MICROPHONE=<source>` picks one of `pactl list short sources`, and
  `KEEPER_TEST_STEPS="wait 2; pause; wait 1; resume; sh <command>; wait 2"` says what
  happens to it; with `PULSE_SERVER` set to a private PulseAudio it is nobody's room).
  It records the room you are in: delete the folder afterwards.
- Real capture needs a **signed build**: sign keeper and the `keeper-rec`
  sidecar with an Apple Development certificate (a free Personal Team works).
  macOS 15+ is documented to reject ad-hoc-signed ScreenCaptureKit
  (Cap #1722); empirically on macOS 26 an ad-hoc build can capture once the
  grant is given manually, but **every ad-hoc rebuild invalidates the TCC
  grant** (the grant keys on the code signature) — a stable certificate makes
  the grant survive rebuilds.
- Use `bun run tauri:build:signed` for any local build you intend to *install*
  and record with; add `-- --install` to replace `/Applications/keeper.app` in
  place. It resolves a codesigning identity (`$APPLE_SIGNING_IDENTITY`, or the
  single one in your keychain), signs the sidecar and the bundle, and then
  **fails the build** if the result is still ad-hoc. Run it from Terminal.app:
  codesign cannot reach the login keychain over SSH
  (`errSecInternalComponent`).
- **From a Linux workstation, `bun run install:macos` already does all of that.**
  It rsyncs the tree to the Mac and then dispatches the signed build into the
  Mac's GUI login session through Terminal.app — the one route to the login
  keychain that needs neither root (`launchctl asuser`) nor the account password
  (`security unlock-keychain`). A Terminal window opens on the Mac, its output
  streams back to your shell, and it closes when the build succeeds. There is no
  unsigned install path any more; before this, the script built ad-hoc over ssh
  and merely printed a warning, which cost the TCC grant on every install.

  ### The "infinite Screen Recording prompt" loop

  Symptom: macOS keeps asking for Screen Recording no matter how often you
  approve it, Privacy & Security shows one or more checked `keeper` rows, and
  the only thing that helps is removing the row with `-` and re-adding the app
  by hand — until the next build.

  Cause: TCC stores the grant against the app's *designated requirement*. An
  ad-hoc, linker-signed bundle has a bare `cdhash` requirement — the hash of
  that exact binary — so **every rebuild is a different app** to TCC. The old
  row survives by path, matches nothing, and a new row is added beside it.
  Compare:

  ```
  # ad-hoc (bun run tauri:build, no identity) — churns on every rebuild
  designated => cdhash H"407771706becc059eb9ff4cf73d9699e210429d3"

  # certificate-signed (bun run tauri:build:signed) — stable forever
  designated => identifier "dev.tgorka.keeper" and anchor apple generic
                and certificate leaf[subject.CN] = "Apple Development: ..."
  ```

  Fix: build signed, then clear the accumulated stale rows **once** —
  the scripted equivalent of the manual `-`:

  ```sh
  tccutil reset ScreenCapture dev.tgorka.keeper
  ```

  Start a recording, approve the prompt once, and the grant persists across
  every later rebuild. `SCStreamErrorDomain Code=-3801` is the error you get
  while the grant is missing or stale.
- The hardened runtime needs the `com.apple.security.device.audio-input` and
  `com.apple.security.device.camera` entitlements
  (`src-tauri/crates/keeper/keeper-rec.entitlements`) or TCC will refuse to
  even show the microphone/camera prompts.
- Segments are fragmented **QuickTime `.mov`**, not `.mp4`, on purpose: the
  macOS 26 fragmented-MP4 muxer is permanently poisoned by wall-clock-slow
  sample delivery (an idle, static screen), failing the segment finalize with
  `-11800/-16341`. The `.mov` fragment path is healthy under the same
  traffic, and a frame-rate idle heartbeat keeps the writer dense so
  fragments keep flushing through idle stretches.
