# A recording device another program serves

A wearable microphone, a dictaphone: a device that records by itself and is read now and then. keeper speaks to no
such device. A **device program** does, and keeper starts it: when the person presses *Sync now* on the device's row
under Devices on the map, and by itself once an interval while they switched that on there. It works on macOS and
Linux, with no window open too where `keeperd` runs.

Without a program nothing of this is there: no row, no run, no message. keeper brings none and names none. Why it is
built so: [D-107](decisions/D-107-a-program-of-its-own-serves-a-recording-device.md).

## The definition

`device-source.json` in keeper's data directory, written by whoever installs the program. It stays on this computer: no
drive, no server and no log holds it.

```json
{
  "version": 1,
  "name": "Recorder",
  "source": "recorder",
  "program": "/opt/recorder/bin/recorder-sync",
  "device": "/home/ada/.config/recorder/device",
  "drive": "/home/ada/drive",
  "recordings": "media/recordings",
  "page": "activity/devices/recorder.md",
  "every_minutes": 120,
  "take": false
}
```

| key | value |
| --- | --- |
| `name` | what a person calls the device, in the row and in each page's title |
| `source` | the `source` its recordings carry in `recording.json` ([recording.md](recording.md)): letters, digits, `-` and `_` |
| `program` | the program, by its whole path |
| `device` | a file that tells the program which one device is meant. keeper hands on the path and never reads it, so an address stays out of keeper |
| `drive`, `recordings` | the drive's folder on this computer, and the recordings folder in it |
| `page` | the device's page in the drive |
| `every_minutes` | how often it runs by itself, 15 at least |
| `take` | whether a run may take recordings off the device; `false` when absent: a run only looks |

A key keeper does not know refuses the file, and the row says so.

## What keeper asks

```text
<program> sync --state <folder> --device <file> --into <recordings folder> [--auto] [--take]
```

- `--state` is a folder of the program's own, for this user alone. It keeps there what it brought until that stands in
  the recordings folder.
- `--auto` marks a run nobody pressed for. Without `--take` the program takes nothing off the device and frees nothing
  on it.
- A program holds the device no longer than it must, and asks for its sound in parts where the device forgets what it sent,
  read or not: a cut then costs one part.
- keeper starts one run at a time. `SIGTERM` asks it to stop: it lets the device go, stores what it has and ends. After 8
  seconds it is killed, so what it stored must outlive that. One that says nothing for 15 minutes is stopped the same way.
- When keeper's app itself quits, the program is told to stop and may end after keeper, with nobody left to read it. So
  a program lets no second one of itself run beside it.

A program **must** store every byte safely before the device may forget it, connect to the one device in `--device` and to
no other, hand over each recording once, and write `recording.json` last. What waits in `--state` it hands over first, also
when the device is away.

## What the program says

One JSON object a line on its standard output. keeper passes over an `event` and a key it does not know.

| `event` | keys | |
| --- | --- | --- |
| `phase` | `phase`: `connecting`, `connected`, `downloading`, `saving`, … | shown while it goes. `connected` once the device is |
| `progress` | `bytes_done`, `bytes_total`; `seconds_done`, `seconds_total` | the seconds are of sound: with them keeper says how much came and how long the rest takes |
| `recording` | `source_id`, `folder` | one was handed over |
| `look` | `device`: `battery_pct`, `stored_minutes`, `stored_seconds`, `free_seconds`, `capacity_seconds`; `still_connected` | the last word of a run without `--take` |
| `done` | `outcome`: `complete`, `nothing_new` or `partial`; `battery_pct`, `lost_overwritten`, `not_arrived_seconds`, `lost_seconds`, `overwritten_seconds`, `still_connected`; `stored_seconds`, `free_seconds`, `capacity_seconds` | the last word |
| `failed` | `code`, `waiting`, `not_arrived_seconds`, `lost_seconds`, `overwritten_seconds`, `still_connected`; `stored_seconds`, `free_seconds`, `capacity_seconds` | the last word. `waiting`: something was taken off the device that is not in the drive yet, and stands in `--state`. It is never left out where that is so: without it keeper says that nothing was taken |

**A program compares** what the device announced with what is whole on disk, after every run, and says the difference:

- `not_arrived_seconds`: sound the device announced in this run that is not whole here. The device may have it still. Left
  out, the run did not get to ask.
- `lost_seconds`: sound the device has let go of that never arrived here. Another program may have taken it. Each second is
  said once, and one that nobody heard is said by the next run.
- `overwritten_seconds`: the same of sound the device wrote over because its memory was full.
- `stored_seconds`, `free_seconds`, `capacity_seconds`: how much sound the device held as it was asked, how much more fits once
  the run is over, and how much fits at all. On an empty device the last two are the same.
- `still_connected`: whether this computer is still connected to the device although the program let it go. A program asks
  the system for that, and does not take a disconnect that was accepted for one that happened. Left out, nobody asked.

**Of the device itself** a `look` says inside `device`, and a `done` beside its other keys: `model`, `firmware`, `hardware` and
`charging`. Both may have `signal_dbm`, how strong it was heard before it was connected. keeper shows what it is told, with
the time, for as long as the device is away. A `failed` that says how much fits renews how much waits, and the rest stands.

`code` is `not_reachable` (out of reach, or another program holds the device: the two look alike), `bluetooth`,
`not_supported`, `disk_full`, `storage_unwritable`, `folder_missing`, `cancelled`, or any other for a failed connection.
keeper has its own words for each and shows none of the program's.

## After a run

- **Each new recording gets a page** beside the years' folders, as keeper's own do: `<date>-<source>-<time>.md` with its
  times, length, source, device and player, and `time_quality: uncertain` where the source does not vouch for the time. It
  holds facts alone and no word of what was said. A page a person deleted is not made again.
- **The rows** have the last run and the last fetch with their results, the battery and whether it charges, how much sound
  waits, how much more fits, when the next run is, and what the device is. The same stands on the folder's own strip.
- **That it is not connected is said to be on purpose.** keeper connects for the seconds of a run alone: a device that is held
  may store nothing it hears, and it costs both batteries. So nothing refreshes the battery while the rows are open either: a
  look of a few seconds each time would cost more sound than the figure is worth. The button asks when the person wants it.
  After a run that failed or ended early it is not said to be on purpose, and where the connection stays up the line says so.
- **Where `take` is false** the button says *Look*, not *Sync*, and a line says that a look takes nothing off.
- **What did not arrive** is a warning on the row, on the flag of Devices and in Notifications, with how much it is. What is
  lost or overwritten stands until the person presses *Seen*: a good run after it does not hide it, and more of it is added.
  What a run did not get stands until a run finds out what became of it, also while the device is out of reach. A connection
  that stays up is a warning until a run says that it is down, and the next run comes as after a failure.
- **How much more fits** is a line of its own. A device fills while it is away, when nobody can ask it, so keeper reckons with
  the sound a day that its runs found (six hours until then, three at least). It warns once six hours would be left if the
  days were half as loud again.
- **While runs go by themselves** the clock and the definition are looked at once a minute, so a computer that slept is not
  late by its sleep.
- **After a failure** the next run by itself comes in 15 minutes, then 30, then an hour, and never later than the
  interval. Any success goes back to the interval.
- The switch, the last run and which recordings have their page are kept in `device-source/` beside the definition.
