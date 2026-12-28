# Search

The River has a search bar in the sky. It searches every drive on the map, whatever stone you stand
on, and shows what it found on a stone of its own, with a lantern on it. Put the lantern out (Escape,
or the ×) and the river is as you left it.

The first half of this page is for a person. The second, from [Cypher](#cypher), is the language the
bar also takes; it is the same for agents, who reach all of it through
[`keeper-cli` and MCP](#for-agents-keeper-cli-and-mcp).

## Searching

Press the bar, or Alt K (⌘ K on a Mac, Ctrl K elsewhere), and type. The answer comes as you type.

| Tab | Finds |
| --- | --- |
| Best match | what has your words, and what means the same; start here |
| Exact words | only what has your words, as you wrote them |
| Meaning | what means the same, in Polish or in English, whatever its words are |
| Cypher | what a question about how things are connected finds |

- Capitals and accents never matter: `lodz` finds `Łódź`. The last word may be half written.
- `"two words"` finds them side by side. `-word` leaves out what has that word.
- A drive that takes long holds up no other: the stone shows what the others found, says `Still searching
  tgdrive.`, and lays the rest in when it comes.
- Each result shows the passage that matched, with the matched words marked, and says why it is there:
  `name`, `words` or `meaning`.
- **Nothing narrows the search but the chips under the bar**: which drives, only under the stone you
  are on, folders or files, a priority, a `#tag`, a `key=value`. Each one that is on is named on the
  stone, and a press takes it off. While no word is written the folded bar says what it is limited
  to, and its × clears that.
- **A `#tag` finds what lies below it too**: `#product` finds what is tagged `product` and what is tagged
  `product/benchmarks`, never what is tagged `products`. A kept search asks the same way, so one kept with
  a tag may now find more. A query does not: [there](#what-a-query-can-do) a tag is its exact text.
- A `key=value` takes a property by its short name, as a query does: `status=final` becomes
  `okf:status=final`. Where several end so it asks which one you mean.
- The stones on the right are the folders that hold most of what was found. Press one to look only
  under it.
- The last eight searches are kept under **Recent**, on this device alone, each with what it was
  narrowed to: words that found something, and every query that ran, also one that found nothing.

The magnifier on a stone is another search: it filters that stone's own list and nothing else.

### With a result

| Do | What happens |
| --- | --- |
| click or Enter on a folder | go there; the search ends |
| click a file | pick it and open its Inspector, folded; the arrow beside it opens the file |
| double click, or Enter on a file | open it |
| I | the inspector |
| right click, Menu or Shift F10 | everything else: Show on the map, Only under this folder, Copy link … |

A file that is `not on the map` has no place in the graph. It opens like any other.

### What is searched

On this device, and nowhere else:

- every folder and file on the map: its name, description, tags and properties;
- every other live file of the drive, by its name and folder;
- the text inside files: Markdown, plain text, HTML, Org and reStructuredText; and, by words alone,
  tables, logs (CSV, JSON lines and so on) and [source code](#source-code). A file over 2 MiB is found
  by its name.

What lies in `temp` (or `99-temp`) at the top of a drive is never searched, not even by its name, and
what lies under a folder called `node_modules`, `.git`, `.svn`, `target` or `__pycache__` is left out
whole too. For everything else you say yourself [what is left out](#what-is-left-out). Text inside PDF and Office files, pictures and sound is not searched yet: such a file is found
by its name.

**Notes that are only on the server** are searched too. keeper fetches the Markdown, Org,
reStructuredText and plain text files this device does not have, from your keeper server and as it
fetches a file you open, and keeps them in the drive's file cache, never in the drive's folder. It does
so by itself, one file at a time and out of your way, and begins again by itself after you were
offline. It fetches nothing while less than 1 GB is free on the disk, and nothing the server does not
let you read. On a computer it goes on with source code then. When a note is written anew or deleted, its
old text goes from the cache an hour or so later, unless you or an agent opened it. **Everything else
stays where it is**: a web page, a table or a log that is only on the server is found by its name, until
you open it.

While keeper reads the files for the first time the stone says how far it is (`Reading the files:
1,240 of 4,914`), and the results grow by themselves.

The meanings are read after the words. Until they are, the stone says `Meanings are still being read, so
more may be found soon.`; it says so for a moment after keeper starts too, while the model wakes up.

**What a file means is read from its text and from what stands around it.** Each passage of a text is
given to the model under a few lines: the folders the file is in, its tags, its title (or its name,
when it is not on the map) and its description. So a file is found by what those mean too. The result
shows, and marks words in, the text alone. A folder, and anything else on the map with a description,
is found by that. A longer overview of a file, where there is one, is never read for the search. A text
of fewer than four words is found by its words alone: neither it nor what stands around it is read for
its meaning.

keeper makes every meaning itself, on this device; none comes with the context engine's copy of a
drive. That is once for every passage, some 70 ms each on a quiet computer, in the background and
behind every question. After a change:

| What changed | What is read again for its meaning |
| --- | --- |
| a passage | that passage |
| a file's folder, its tags on the map, or its name when it is not on the map | every passage of that file |
| a file's title or description on the map | every passage of that file, and the description itself |
| a folder's name or place | every passage of every file under it |

The name of a file on the map is no part of its meaning, since its title stands there: renaming it has
nothing read again. After any other change around a text, the old meaning of its passages answers until
the new one is there; when keeper is restarted in between, those passages are found by their words until
it is. An edited text, and a changed description itself, is found by its
words until it is read again.

**Meaning** needs keeper's embedding model on this device, and the background service `keeperd`,
which reads with it. Without either the search goes by words and says so in one sentence.

### Source code

The files of a project are found by the words in them, and never by what they mean. A file is one of
them by its name: `main.rs`, `query.sql`, `Dockerfile`, and the settings that stand beside them (TOML,
YAML, JSON), but no `.env`, which may hold passwords. The one table of these names is in
`keeper-search`'s `kind.rs`.

- **A name is found whole and by each of its words**: `date` finds `parseDate` and `parse_date`, and
  `parsedate` finds `parseDate`. The beginning of a word counts from its fourth letter on, and other
  forms of a word do not.
- The result shows the line the words stand in.
- **By its name only** is found a source file over 1 MiB, one that is not UTF-8, one in a folder called
  `vendor`, and what a tool wrote: a lock file, a `*.min.js`, and JavaScript or CSS with lines as long as
  that has.
- **On a computer** keeper fetches the source files that are only on the server, one at a time and after
  the notes, into the drive's file cache. A phone keeps no index and fetches none; `keeper-cli serve`
  fetches none either.
- **A computer holds 1 GB of source code** at most, all its drives together. Of a drive with more than
  there is room for, it holds the files that were changed last; the others are found by their names and
  are not fetched.
- **Notes are found as if there were no source code**: the same ones, in the same order. What is found by
  the text of source code alone stands after what is worth the same, and has the places the others leave
  among the thousand an answer has at most.

**To switch it off**, leave out the folder your projects are in, `files/code` say, with `by its name only`
([below](#what-is-left-out)). The words of all that is in it go, those of the projects' notes too, nothing
more of it is fetched, and the disk has the room it took in the index back within the hour, where that is
more than 64 MB. What was fetched stays in the file cache, as every file does.

**What it costs**, measured on 23 December 2026 over an invented tree of 77 projects: 34,000 files of
640 MB together, of them 25,500 source files of 396 MB, beside 2,000 notes. The computer has 16 threads and
was busy with other work (a load of 20 to 25).

| What | |
| --- | --- |
| to read it all, once it is on the disk | 48 seconds, the notes within the first 8 |
| the index's file | 688 MB, of them 62 MB without source code: 1.6 times what the source files take |
| a question of the bar, typed letter by letter | half of them within 18 ms, 19 of 20 within 63 ms |
| to switch it off | the words are gone after 29 seconds, and the disk has the room back after 50 |

What is fetched takes its own room in the file cache beside that. To make the table again:

```sh
cargo nextest run --release --manifest-path src-tauri/Cargo.toml -p keeper-search \
  --run-ignored only --no-capture repositories
```

### What is left out

Each drive has a list of what its search leaves out. A line names a folder, with all that is in it, or a
tag, with all below it (`tag:life/health` stands for `life/health/sleep` too), and what is left of it:

| It is found | What the search makes of it |
| --- | --- |
| by its words, not its meaning | its words; nothing of it is given to the model |
| by its name only | nothing but its name: no word of its text, its description, its properties or its tags |

- **On the map:** `Leave out of the search…` in a stone's menu.
- **In Settings:** Notes › What the search leaves out. It lists the lines of every drive, each with how
  many files it stands for, and takes tags as well. There you also say how large a file may be to have
  its meaning read (16 MB unless you say otherwise; a text over 2 MiB is found by its name in any case).
- **`temp` is never searched**, on no device and whatever a list says.
- A tag is one the file has on the map. In your notes it is one the note has itself, too.
- The list is the drive's, so it holds on every device and for everybody in the drive. Its owner changes
  it. A drive with no list of its own goes by the organisation's.
- **No file is deleted or moved by it**, and it says nothing of who may read a file.

What was made of a folder goes within seconds of your keeper server having taken the change: its words,
its passages and its meanings; with tens of thousands of files in it, within a minute or two. Traces of
its words in the index's file are written over within the hour. When you include it again it comes back:
where its words were kept, only its meaning is read anew, and otherwise its files are read again, those
that are on this device or that keeper fetches for the search.

The search of your [notes](notes.md#finding-text) goes by the same list. What reads the drive itself and
no index goes by none: the search of everything (`⌘⇧F`), which reads the files, a filter in a stone's own
list, and the map's search for the moment in which its index opens, or where there is none, by names,
descriptions and properties. Nor do the searches of recordings and of chats.

The list is `drive/search.toml` in the drive's shared configuration, which the organisation's own drive
holds for everybody else's:

```toml
version = 1

[words]                           # not found by their words; a file's name still is
exclude = ["files/scans"]

[meaning]                         # found by their words, and by no meaning
exclude = ["files/code", "tag:life/health"]
max_mb = 16                       # a larger file has none
```

What `words` leaves out, `meaning` leaves out too. `temp` may stand in either and changes nothing. A key
or a line keeper does not know has the whole document refused; what was left out before then still is,
Settings says why, and keeper changes nothing of such a list. On a device that never could read one, and
until the list has come to it, no meaning is read of anything. `keeper-cli serve` goes by the
organisation's list where it is given that drive with `--home`.

### Which model reads the meanings

keeper reads with `multilingual-e5-small` (`kce-e5-small-384-v1`). On 23 December 2026 it was measured
beside EmbeddingGemma 2: `gemma2/model` is its unquantised ONNX file, and `gemma2/model_q4` the one of
4 bits, in a second run in which today's model found exactly the same. 120 questions of FiQA, each in
Polish and in English, were asked by meaning through keeper's own index over 700 of its documents. Each
document is in the index in one language, half of them in each, and then the other way round. `pl-en` is
a question in Polish whose answer is in English; the numbers are how many had a right answer first,
among the first 5 and among the first 30.

| model | question, answer | asked | first | in 5 | in 30 |
|---|---|---|---|---|---|
| kce-e5-small-384-v1 | pl-pl | 156 | 76 | 111 | 133 |
| kce-e5-small-384-v1 | en-en | 156 | 104 | 127 | 145 |
| kce-e5-small-384-v1 | pl-en | 156 | 52 | 90 | 120 |
| kce-e5-small-384-v1 | en-pl | 156 | 33 | 60 | 109 |
| gemma2/model | pl-pl | 156 | 89 | 121 | 144 |
| gemma2/model | en-en | 156 | 111 | 133 | 148 |
| gemma2/model | pl-en | 156 | 32 | 53 | 93 |
| gemma2/model | en-pl | 156 | 67 | 111 | 133 |
| gemma2/model_q4 | pl-pl | 156 | 87 | 120 | 145 |
| gemma2/model_q4 | en-en | 156 | 108 | 131 | 147 |
| gemma2/model_q4 | pl-en | 156 | 31 | 53 | 87 |
| gemma2/model_q4 | en-pl | 156 | 66 | 106 | 136 |

What it led to is [D-55](decisions.md). What was measured, all from Hugging Face:

| What | Repository | Revision | Files |
| --- | --- | --- | --- |
| EmbeddingGemma 2 | [onnx-community/embeddinggemma-2-ONNX](https://huggingface.co/onnx-community/embeddinggemma-2-ONNX) | `daa72c51243991dfcaf9f9137d2c573d8f7790c0` | `tokenizer.json`, `config_sentence_transformers.json`, and `onnx/model.onnx` or `onnx/model_q4.onnx`, each with its `.onnx_data` |
| FiQA in English | [mteb/fiqa](https://huggingface.co/datasets/mteb/fiqa) | `5e59eeb3a7df6b85882112b747008547c21587ea` | `corpus.jsonl`, `queries.jsonl`, `qrels/test.tsv` |
| FiQA in Polish | [clarin-knext/fiqa-pl](https://huggingface.co/datasets/clarin-knext/fiqa-pl) | `2e535829717f8bf9dc829b7f911cc5bbd4e6608e` | the corpus and the queries |

To make the table again, or to measure another model, with Python's `numpy`, `onnxruntime` and
`tokenizers`:

```sh
python3 scripts/bilingual-questions.py ~/fiqa ~/fiqa/questions.json   # --help says what ~/fiqa holds
KEEPER_CONTEXT_DIR=~/.local/share/keeper-native KEEPER_QUESTIONS=~/fiqa/questions.json \
KEEPER_OTHER_MODEL="python3 $PWD/scripts/embedding-model.py $HOME/gemma2" \
  cargo nextest run --release --manifest-path src-tauri/Cargo.toml -p keeper-search \
  --run-ignored only --no-capture two_models
```

For the file of 4 bits, `--onnx onnx/model_q4.onnx` stands after `$HOME/gemma2`. A run takes from half
an hour up. The questions are other people's texts and stay out of the repository.

### Where the index is, and how to drop it

Each drive has an index of its own on this device, one SQLite file beside the drive's replica:

```text
<data directory>/hq/servers/<server>/<drive>/<you>.search
```

The data directory is `~/Library/Application Support/dev.tgorka.keeper` on a Mac and
`~/.local/share/dev.tgorka.keeper` on Linux. The file holds the words of your files, so only you can
read it, and it goes when the drive leaves this device, or ten minutes after the server removed the
device; from the first of them it answers nothing. A text that
is here only in the context engine's copy of the drive is found as long as that copy may be read: at
most a day without the server. The index of the largest drive we have takes about 185 MB with
meanings, 84 MB without; [source code](#source-code) comes to that.

It is a cache: nothing is lost with it. To drop it, quit keeper (and stop `keeperd`, where that keeps
your drives), delete the `.search` file with its `.search-wal` and `.search-shm`, and start again.
keeper builds a new one. One that is damaged, or was made by another version, is rebuilt by itself.


## Commands in the bar

The bar also finds keeper's own places by name, under `Places`, before what is in the drives, and has the commands
of the palette behind `>` (all-in-river Story 4.1). Both are of keeper's app window alone; a text after `>` is asked of
no drive.

The bar also takes commands. Tab completes one step at a time; Enter opens what the command prepares,
and nothing is recorded, sent or changed before you say so there.

| Type | Enter opens |
| --- | --- |
| `recordings::new` or `/recording` | a new recording |
| `recordings::new::<drive>` or `/recording <drive>` | a new recording that goes to that drive |
| `graph::cypher` or `/cypher` | the query editor |
| `/nixi <text>` | a conversation with the text as a draft, never sent by itself |

A command is `/name`, or a module's name with `::` after it. Everything else is searched for, also the
plain word `recording`, code such as `std::vec` and a path such as `/etc/hosts`. A command keeper does not
know says so and is not searched for.

## Asking the graph

Words find what a file says. A question about how things are connected — which folder holds the most
files, what links to this note, how two things are joined — is a query, and you need not know the
language to ask one. In the **Cypher** tab:

- **pick a sentence** and fill its blanks: `Files linked from [a note]`, `How [this] and [that] are
  connected`, `What changed most recently in [a folder]`;
- **or build one** from choices: `Find [folders] that [contain] [files]`, `show [how many of each]`;
- **or look a name up** in the list of what your drives use, and press it;
- **or type**: completion opens by itself, and Ctrl Space opens it anywhere.

All four write text in the bar, so you see the query each choice makes. Run it with Ctrl Enter (⌘
Enter); run another while it runs, and that one is answered instead. A mistake is underlined where it
is, with one sentence and, when keeper knows what you meant, a button that writes it. A query pasted
in the bar goes to this tab whole, with its lines.

**What you wrote stays.** Go to another tab, end the search, travel: the query is under **Cypher**
when you come back. Only the × in the panel empties it, and `Put back what you wrote` brings it back.
The same button is there when a question or another query took its place.

**Where it is asked.** The drives and `Only under …` stand under the tabs here too. They are the same
chips as for words, and hold for the run, the check while you write, and the names on offer. The other
chips do not: a query says itself what it looks for. When it uses a name that is only elsewhere, it
says so (`Not under Journal.`), and `Search everywhere` runs it on the whole map.

### Reading an answer

- One column of files or folders is a list, like any search.
- Anything else is a table. What stands in it opens, is inspected and has a menu as a row of a list
  does; the arrows walk it. A list in a cell shows three things and `+4`: press it to see them. A
  long table scrolls, a wide one sideways too.
- One row alone is written out, each column over its value, and a path goes down the stone with what
  joins its steps.
- A query runs in each drive that is asked by itself and never joins two of them. Their rows stand
  drive by drive. A drive that has no such name as the query uses is told in one line, and the others'
  rows are there: it is a mistake only when no drive has it.
- **Copy** takes every row of the answer, not only those in view, as a Markdown table with links, as
  CSV, or as JSON. The window asks for 200 rows a drive, so an answer with more is copied as far as
  that. Of a list longer than 20 things the first 20 are named and the others counted; JSON has the
  ids of all.

## Cypher

keeper reads [openCypher](https://opencypher.org), the language of Neo4j: the part of it that reads.
A query draws what it looks for. `(folder:Folder)` is a node of a kind, `-[:contains]->` a relation
and the way it goes.

```cypher
MATCH (folder:Folder)-[:contains]->(file:File)
RETURN folder, count(file) AS files
ORDER BY files DESC
LIMIT 25
```

Every query that stands in a block of its own like this one is run by a test, over a small harbour of
a drive.

### What is in the graph

**Nodes.** `Folder` (its own name is `Collection`), `File` (`Resource`), other kinds a drive may
have, such as `Concept`, and one `Tag` for each tag in use. A file that is not on the map is no node:
[`search.words`](#starting-from-a-search) does not find it, and the bar's own search does.

**Relations.** `contains` joins a folder to what is in it, `links_to` a file to what it links to,
`HAS_TAG` anything to its tags. A drive may use more.

**Properties.** What was written on the node, and what keeper knows of every one:

| Property | What it is |
| --- | --- |
| `name`, `title` | its name; both say the same |
| `path` | the folders down to it: `Notes/Journal/2026/Harbor walk` |
| `description` | when it has one |
| `extension` | a file's, in small letters: `'md'`; `'page'` for a page of Keeperbook (`*.page.html`) |
| `date` | as text: `'2026-12-18'` |
| `priority` | `'high'`, `'normal'` or `'low'`: 0–33, 34–66 or 67–99 of its `keeper:priority`, and `'normal'` without one. The number itself is `` n.`keeper:priority` `` |
| `tags` | a list of texts, empty when there are none |
| `id`, `kind` | its id, and its kind as the drive stores it |

A `Tag` has `text`. A property that is not there is `null`, and a condition on `null` is not met.

```cypher
MATCH (file:File)
WHERE file.status = 'draft' AND 'sea' IN file.tags
RETURN file, file.path, file.date AS changed
ORDER BY changed DESC
```

**Your drives' own names** are in the panel's list, and `graph.vocabulary` prints them with counts,
the kinds a relation joins, and the most frequent values.

### How a name is written

Capitals never matter: `:folder` is `:Folder`. Many names are stored with a namespace, as
`okf:links_to` and `okf:status`; write what follows the colon, `links_to` and `status`. Only when two
end alike must you say which, whole and in backticks: `` file.`my:status` ``. A few names keeper knows
in every drive, used there or not: `status`, `type`, `links_to` and others of its own. So a drive's
own `my:status` is always written whole.
A name with a space or another odd sign stands in backticks too.

In several drives a name may be short in one and shared in another. The panel then offers the whole
one, which all of them read.

### What a query can do

```cypher
MATCH (:Folder {name: 'Notes'})-[:contains*]->(thing)
RETURN DISTINCT thing
ORDER BY thing.name
```

This is everything in a folder, at any depth. `*1..3` goes on for one to three relations, and `*` for
as many as there are when only what it reaches is asked, with `RETURN DISTINCT` or in `EXISTS`. Any
other `*` stops at 15 and says so.

```cypher
MATCH (one {name: 'Jetty repairs'}), (two {name: 'Tides'}),
  path = shortestPath((one)-[*..8]-(two))
RETURN path, length(path) AS steps
```

```cypher
MATCH (thing)-[:HAS_TAG]->(:Tag {text: 'sea'})
OPTIONAL MATCH (thing)-[:links_to]->(other)
RETURN thing, collect(other) AS links
ORDER BY size(links) DESC, thing.name
```

`OPTIONAL MATCH` keeps a thing that links to nothing; `collect` puts what it found in one list. A tag in a
query is its exact text: `{text: 'sea'}` does not find `sea/tides`. This finds what lies below it too:

```cypher
MATCH (thing)-[:HAS_TAG]->(tag:Tag)
WHERE tag.text = 'sea' OR tag.text STARTS WITH 'sea/'
RETURN DISTINCT thing
```

```cypher
MATCH (note:File)
WHERE NOT EXISTS { (note)<-[:links_to]-() }
RETURN note
```

```cypher
MATCH (file:File)
WHERE toLower(file.name) CONTAINS 'pilot' OR file.name =~ 'Tide.*'
WITH file, CASE WHEN file.priority = 'low' THEN 'later' ELSE 'soon' END AS when
RETURN when, count(*) AS files, collect(file.name) AS names
```

- **Clauses:** `MATCH`, `OPTIONAL MATCH`, `WHERE`, `WITH`, `UNWIND`, `RETURN`, `DISTINCT`,
  `ORDER BY`, `SKIP`, `LIMIT`, `UNION`, `UNION ALL`, `CALL … YIELD`, `CALL { … }`.
- **Patterns:** several at once, either way or both (`--`), several types (`[:contains|links_to]`),
  any number of relations, properties inside (`{name: '…'}`), a name for the whole path,
  `shortestPath`.
- **Conditions:** `=`, `<>`, `<`, `>`, `IN`, `STARTS WITH`, `ENDS WITH`, `CONTAINS`, `=~`, `IS NULL`,
  `AND`, `OR`, `XOR`, `NOT`, `CASE`, `EXISTS { … }`.
- **Functions:** some seventy, for texts, numbers, lists, dates, paths and groups. The panel lists
  them as you type, and `graph.vocabulary` prints each with what it does.
- `CALL db.labels()`, `CALL db.relationshipTypes()` and `CALL db.propertyKeys()` list the names in
  use, whole.

### Dates

**A date is text**, as `'2026-12-18'`, and texts of that form sort and compare as dates do. `date()`
is today and `datetime()` is now, as text too; `duration('P30D')` or `duration({days: 30})` is a
length of time, to add to a date or take from it.

Two whole moments, each with a time and a zone, compare as the instants they are, whatever their
zones. A moment beside a day alone goes by its own clock, so `file.date >= '2026-12-18'` holds all
that was written on that day. `ORDER BY`, `min` and `max` put a moment at its instant in UTC.

```cypher
MATCH (file:File)
WHERE file.date > date() - duration({days: 30})
RETURN file, file.date, date(file.date).month AS month
```

`time()`, `localtime()` and `localdatetime()` are not there: use `datetime()`.

### Starting from a search

A query can start from what the search finds, and go on along the graph:

```cypher
CALL search.meaning('what a mooring costs', 25) YIELD node, score
OPTIONAL MATCH (folder:Folder)-[:contains]->(node)
RETURN node, folder, score
ORDER BY score DESC
```

`search.words`, `search.meaning` and `search.best` take the words and, if you like, how many at most
(50 unless you say, 500 at the most). They yield `node`, `score` from 0 to 1, and `passage`, the text
that matched. Where there is no index they say so. Where there is no model `search.meaning` says so,
and `search.best` goes by words. While the index is still being built an answer has a `note` that
says a search in it may miss some.

### What it does not do

- **It only reads.** `CREATE`, `MERGE`, `SET`, `DELETE`, `DETACH DELETE`, `REMOVE`, `DROP`,
  `LOAD CSV` and `FOREACH` are refused by name. Change things from the map or the inspector.
- It never joins two drives.
- SQL's words (`SELECT`, `GROUP BY`, `HAVING`, `LIKE`) are answered with how Cypher says it.
- `USE`, `EXPLAIN`, `PROFILE` and hints with `USING` have nothing to do here, and it says so.

### Limits

A query over one of these stops, with a sentence that names it:

| | |
| --- | --- |
| Time | 5 seconds |
| Looked at | 5 million steps |
| Held at once | 50,000 rows, 160 MB |
| `*` with no upper number | 15 relations, unless only what it reaches is asked; `shortestPath` goes as far as it must, but 15 where a condition is on the whole path |
| Columns | 64 |
| The query's text | 16 KiB; a pattern of `=~`, 4 KiB |

An answer over one of these is cut, and says so:

| | |
| --- | --- |
| Rows | 200 a drive in the window; 1 to 1,000 for a caller, 200 unless it says |
| The whole of it | 3 MB, cut after a whole row |
| Things drawn | the first 20 in a cell, 200 in a row; the count is of all of them |

Three queries run at once in one keeper, and one of these places is kept for the person at this
device. A query that finds none waits two of its five seconds, then says `Other queries are still
running. Try again in a moment.`

A search outside a query (`graph.search`) has five seconds. Three run at once for the callers on the
socket, and one that finds no place for two seconds says `Other searches are still running. Try again
in a moment.` The person's searches need no place: the newest is never refused because of those
before it. A search nobody waits for any more ends.

## For agents: `keeper-cli` and MCP

Three operations, all reads, over what this device holds of one drive. None asks the server for
anything. They are reached like `graph.find`: through `keeper-cli`, and through keeper's MCP server
for the drives the person lets agents read ([Local API](local-api.md)).

| Operation | Answers |
| --- | --- |
| `graph.search` | what says or means some words, best first: a page of hits, each with its passage and why it matched, and how far the index is |
| `graph.cypher` | a query's table, or the `problem` with it |
| `graph.vocabulary` | the names a query can use in this drive, with counts, joins, frequent values, and the functions |

`graph.search` has pages of the first 1,000 hits. Its `count` is how many match, and 1,001 when it is
more than those.

With no keeper running, `keeper-cli` reads a `--state` of its own by itself. `keeper-cli serve` keeps
an index there, as `<state>/<drive>.search`, of each drive it lists, and fetches the notes that are only
on the server for it, as keeper does, into `<state>/<drive>.files`; it fetches no source code. A command
run once fetches nothing.
Where there is no index, `graph.search` goes by names, descriptions and properties and says so.

`graph.find` and `graph.search` take `--tag product` as the bar takes `#product`: with everything below it. Under
a [topic](river.md) (`--collection`) lies what it contains and what carries its tag.

**Ask for the names first.** `graph.vocabulary` prints each as a query writes it, ready to paste.

```sh
keeper-cli graph --database tgdrive vocabulary
keeper-cli graph --database tgdrive search 'mooring fee' --mode best --limit 10
keeper-cli graph --database tgdrive cypher \
  "MATCH (f:Folder) OPTIONAL MATCH (f)-[:contains]->(n:File) RETURN f.name AS folder, count(n) AS files ORDER BY files DESC"
```

```text
folder   files
-------  -----
Notes    3
Harbour  0
Empty    0
3 rows.
```

`search` prints a hit a line, with where it is and why it was found, and under it the passage. What
matched stands in `«…»`:

```text
«Mooring» prices  (Harbour › Notes)  by name, words
    The «mooring» «fee» is due when the boat comes in.
1 found.
```

```sh
keeper-cli graph --database tgdrive cypher 'MATCH (n {name: $name}) RETURN n.path' --params '{"name": "Notes"}'
keeper-cli graph --database tgdrive cypher "MATCH (n) RETURN n.titel" --check
```

```text
No property of a node is called `titel` here; did you mean `title`? (characters 19 to 24)
Write title there.
```

With `--json` a cell says what it is (`kind`), itself in words (`text`), itself as JSON (`value`, where
a node is its id), and the nodes and relations in it.

- `--limit` is the rows you want, 1 to 1,000. `truncated` says there were more.
- `--params '{"name": "Notes"}'` gives values to `$name` in the query. Use it for any text you did not
  write yourself, instead of putting it into the query.
- `--check` only checks the query and returns no row.
- **A mistake is an answer, not an error.** `problem` has one sentence, the range of the words at
  fault (`start` and `end`, in UTF-16 units), what was probably meant (`replacement`), and
  `unfinished` when the text so far is right and only goes on. Put `replacement` in place of that
  range and ask again.
- Over MCP, call the operation by its id with the same fields; `target` names the drive:
  `{"target": {"server": "…", "domain": "tgdrive"}, "query": "…", "limit": 50}`.

`graph.query` and its `KG-Cypher/1` are another, smaller language for a confined worker. Use
`graph.cypher`.
