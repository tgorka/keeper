# Connections: a folder that follows something outside

A connection keeps a copy of something outside in one folder of a drive: repositories, chosen files, recordings.
The copy is ordinary files, searched and kept like any other. This page says what a connection's document holds,
what a runner asks of `keeper-cli`, and what it is never given. Why it is built so: [D-56](decisions.md).

A **runner** is the program that reads the source. It is not part of keeper. It runs on one named machine, under an
identity of its own in the drive, and meets keeper only in the commands below.

## In keeper

**Settings › Sync & drives › Connections** lists what each drive on this device follows. An owner of a drive connects a
source there, changes it and takes it away; the form writes the whole document below, for every kind of source it names.

- **No secret is typed in.** Where a secret is kept is taken as an `op://` reference alone. A text that looks like a
  token is not taken into the field at all, whichever field it is, and never leaves the window.
- **Who may change it.** keeper is not told who owns a drive: the server judges a change. Once it said that this person
  is no owner, the list is read-only with that reason, and they may try again when that has changed. The general drive's
  connections are its operator's.
- **What keeper cannot read** is shown as it stands: a kind of source a newer keeper knows, or a key. It can be removed
  there and is never written over.
- **Removing one deletes no file.** What it brought stays, and right after it can be put back as it was. Offline, a
  change waits and goes out with the link, as for every document of a drive.

**Sync, on the map**, has a row for each connection with its drive's name: when the next run is, or since when it is due,
waits, runs or is late, with the name of the runner that has not started it. Under it stand the last run with what it did or
why it failed, the files changed on two sides, what is gone at the source and kept here, and what was not brought. A
file leads to its place on the map, or to Files. What a run found stands until another one looked, also after one that
failed. A device out of reach of its server says what it heard last and calls nobody late.

*Sync now* stands on such a row, in sight without pointing at it, and the stone says after a press which drive was asked.
It asks for a run at once, which an editor of the drive may do. It is one job however often it is pressed, waits here
while there is no link, and is told as it goes: on its way, waiting for the runner, running, done.

### Two texts of one file

A file that was changed here and at its source is a row under its connection, *Changed here and at the source*. The runner
sent nothing: it put the source's text beside the file, as `<stem>.outside.<ext>`. For a person the two are one entry of
their folder, on the map as in Files, and a search finds either text as that one file.

- **The row opens both**, compared line by line, each line said to stand *here* or *outside*. Of a sheet or a picture the
  size and the time of both stand there. Either can be read whole. The file's own window on the map has the same behind
  *Show both texts*.
- ***Keep the one here*** or ***Keep the outside one*** asks the runner for a run that does it. keeper changes neither file.
  Until that run ends the row says what was chosen and to which runner it was sent. If the run fails, or the runner asks
  once more since one of the texts changed meanwhile, the conflict is there again and says why.
- **The other text stays.** Is the outside one kept, yours is an older version of the file. Is yours kept, the outside one
  stands under *Versions*, *From outside*, where it is read and compared.
- **A Google file that was changed here alone**, where edits do not go back, may take Google's text in the same way.
  GitHub, a calendar, and contacts that only come in offer no choice: their runs act on none.
- **A name alone hides nothing.** The two are one only below the folder of a connection that can go both ways, and only
  where no person and no agent wrote the text last. Any other file of such a name, one of a repository among them, is a file
  like any other.

**A copy of something in Google** says so once above its text in its own window: *Edits are sent* or *Edits stay here*, by the
connection's `direction`, with *Open the original*. Edits of a presentation, a form and the tables beside a sheet stay here
whatever the connection says. keeper knows such a file by its head (`google`) or by the last run that listed it.

What the window shows is one view model, `keeper_settings::connections`; it is read by `keeper_core::hq::connections` in
the app and in `keeperd` alike. Why it is built so: [D-88](decisions.md), and for the two texts [D-95](decisions.md).

## The document

`connections/<name>.toml` in the drive's shared configuration, written by an owner of the drive. `<name>` is a
lowercase word of at most 32 characters.

```toml
version = 1
provider = "github"
account = "ada"
include = ["ada/*", "byte-works/site@release"]
every = "1d"
runner = "runner-1"
target = "files/code"
```

| key | value | when absent |
| --- | --- | --- |
| `version` | `1` | refused |
| `provider` | `github`, `google` or `omi` | refused |
| `account` | a label of 1 to 64 characters, for people | refused |
| `secret` | where the source's secret is kept: `op://<vault>/<item>`, never the secret; refused for `github`, whose runner has a sign-in of its own | the provider's token comes from a broker |
| `include` | 1 to 500 lines: `<owner>/*` or `<owner>/<repository>` with an optional `@<branch>`; `file:<id>`, `folder:<id>`, `contacts` or `calendar:<id>`; `*` for `omi` | refused |
| `branch` | GitHub alone: `default`, each repository's own main branch, or a name | `default` |
| `direction` | `in`, or `both` for `google` | `in` |
| `every` | `15m`, `1h`, `1d` or `manual` | `1d` |
| `runner` | the name of the one machine that runs it | refused |
| `target` | a folder of the drive, by its path | refused |
| `keep_days` | 0 to 3650: how long a replaced version stays, 0 keeping all | 7 for `github`, else the drive's own rule |
| `trusted` | whether agents may read the copy as the drive's own words | `false` |

Any other key is refused, and so is a value that looks like a credential, wherever it stands. No two connections
have one target. A refusal names the key and never repeats its value.

The target is in the domain's only drive, or in the one named `main` when it has several. The folder must be there:
a runner makes folders below it, never the target itself.

## When it runs

A run is due when `every` has passed since the last one ended, however it ended, or at once when there was none. A
run a person asked for is due at once and comes first; a `manual` connection has no other. A run is late when it has
been due for longer than `every`. Only the machine the document names takes a run. When the document names another
machine, a run that waits for the former one is passed over.

## The commands

Each takes `--state --url --database --actor --client --token-file` before its verb and, with `--json`, prints one
JSON line. The token is read from the file alone, which only its owner may read (`0600`). Give
`connections` and `files` a state folder each: a command holds its folder while it runs, and a run is renewed while
its files go up.

| command | answer |
| --- | --- |
| `keeper-cli connections ls` | `{"connections": [{"name", "document", "last_run", "due_ms", "late_since_ms"}]}`; a document that is refused is `null`, with `refused` naming its key |
| `keeper-cli connections claim --runner <name>` | `{"run": {"job_id", "attempt_id", "connection", "document", "params", "target_entry_id"}}`, or `{"run": null, "next_due_ms"}` |
| `keeper-cli connections renew --job <id> --attempt <id>` | `{"renewed": true}`; refused `cancel_requested` or `stale_attempt` |
| `keeper-cli files mirror --drive <name> --to <entry id> --changes <file>` | `{"added", "changed", "removed", "unchanged", "conflicts", "skipped"}` |
| `keeper-cli connections finish --job <id> --attempt <id> --result <file> [--nodes <file>]` | `{"finished": true}` |
| `keeper-cli connections finish --job <id> --attempt <id> --failed <code> --sentence <text>` | `{"finished": true}` |

Exit codes: `0` done, `1` may succeed later, `2` refused and always will be, `4` the end of the run waits and goes
out with the next `claim`. A refusal's line is `{"ok": false, "code", "error"}`; words that are no command are answered
`"error": "usage"` and no `code`.

While the drive's rows are still arriving, as on a runner's first call, a command answers `not_here_yet` with `1` and
the next call goes on from there. So does `files ls --entry`: a folder half here must not look as if files were gone.

- `document` holds every key, what the text leaves out filled in. `target_entry_id` is `null` when the folder is not
  there.
- `due_ms` is `null` while a run is under way and for a `manual` connection nobody asked for. It is `0` for one that
  never ran when nobody can say since when it is due; that one is never called late.
- A run is this machine's for 360 seconds after `claim` and after each `renew`. A run that was cut is claimed again
  under the same job: at once by the same client, by another when its time is over. It has three attempts.
- Of the failures, `connection.sync.source_unavailable` gives the run back while it has attempts left, to be claimed
  again after five minutes, then after ten; `.signed_out`, `.document_refused`, `.target_missing` and `.drive_refused`
  end it.

## The change list

```json
{
  "version": 1,
  "complete": false,
  "items": [
    { "path": "app/src/main.rs", "from": "stage/0001", "executable": false },
    { "path": "app/old.rs", "removed": true }
  ]
}
```

`path` is relative to the target, `from` to the list's own folder. With `complete`, a file the list does not name is
removed. An item may carry `over`, a content id: it then replaces or removes the file only while it holds that content.

- **What is somebody else's stays.** A file is replaced or removed only if the runner's identity wrote it last. Any
  other is a conflict: `changed_here`, or, for an item with `over`, `changed_both` when the file holds another content
  and `removed_here` when it is gone.
- **What cannot stand in a drive is skipped with its reason:** a link, a name the drive does not take, one that
  differs from another only in case, one that is taken by a folder.
- **What goes, goes first.** A folder the removals leave empty is dropped, unless somebody else made or renamed it.
  So a folder renamed only in case, and a file where a folder stood, arrive in one list. A folder that cannot be
  dropped, because something else is in it, keeps its name and takes the files as it is.
- **`files ls` tells the runner all that is there**, the text it put beside a file among it, with `outside_of` where keeper
  shows the two as one.
- **`complete` goes by folders too.** A folder somebody else made or renamed is theirs with all that is in it: what
  the list does not name there stays, and is told as `changed_here`.
- **At most 128 files and folders are one change,** each folder before what is in it. A list that was cut is given
  again: what stands already is `unchanged` and is not sent. Every change of one call shares one change set, and each
  can be reversed in keeper.

## The nodes file

`{"nodes": [{"path", "title", "description", "url"}]}` gives folders below the target a place on the map: each one
collection under the nearest folder that is on it, with the source's address in `okf:resource`. A node that says this
already is not written. A title or a description somebody else wrote stays, and a node taken off the map is not put
back. While the document does not say `trusted`, words the run writes carry the mark of outside content. A folder with
no place there, or one the graph refuses, is told as skipped in the run's result, and the run ends.
