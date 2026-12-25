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
| `phase` | `phase`: `connecting`, `downloading`, `saving`, … | shown while it goes |
| `progress` | `bytes_done`, `bytes_total` | |
| `recording` | `source_id`, `folder` | one was handed over |
| `look` | `device`: `battery_pct`, `stored_minutes` | the last word of a run without `--take` |
| `done` | `outcome`: `complete`, `nothing_new` or `partial`; `battery_pct`, `lost_overwritten` | the last word |
| `failed` | `code`, `waiting` | the last word. `waiting`: something was taken off the device that is not in the drive yet, and stands in `--state`. It is never left out where that is so: without it keeper says that nothing was taken |

`code` is `not_reachable` (out of reach, or another program holds the device: the two look alike), `bluetooth`,
`not_supported`, `disk_full`, `storage_unwritable`, `folder_missing`, `cancelled`, or any other for a failed connection.
keeper has its own words for each and shows none of the program's.

## After a run

- **Each new recording gets a page** beside the years' folders, as keeper's own do: `<date>-<source>-<time>.md` with its
  times, length, source, device and player, and `time_quality: uncertain` where the source does not vouch for the time. It
  holds facts alone and no word of what was said. A page a person deleted is not made again.
- **The row** has the last run with its result, the battery as the device said it last, and when the next run is.
- **While runs go by themselves** the clock and the definition are looked at once a minute, so a computer that slept is not
  late by its sleep.
- **After a failure** the next run by itself comes in 15 minutes, then 30, then an hour, and never later than the
  interval. Any success goes back to the interval.
- The switch, the last run and which recordings have their page are kept in `device-source/` beside the definition.
