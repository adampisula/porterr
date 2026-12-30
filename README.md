# Porterr

Give it a torrent of an audiobook, book or comic. It sends it to qBittorrent under the right category, waits
for it, works out what it is, and copies it into every library app that wants it, in the folders and file
names that app expects. When it isn't sure what something is, it asks.

Downloads are only ever read, so torrents keep seeding.

## Start it

```bash
mkdir -p porterr/data && cd porterr     # with compose.yaml from this repo
$EDITOR compose.yaml                    # your folders, under "volumes"
docker compose up -d
```

Folders work as in Radarr: mount what Porterr should see, then choose the folders on the Connections page. It
needs the folder qBittorrent downloads into, and the ones your libraries are in. With the same path on both
sides, such as `/mnt/media:/mnt/media`, a path means the same everywhere. `.env.example` lists what else can be set.

Open it on port 8097 and create the first account, which is the admin. The first page then walks through
the three things it needs: a download client, a library and the lookups.

## Connections

Everything Porterr talks to is a connection. Add as many of each as you like, each with its own settings.

| Kind | Types |
| --- | --- |
| Download clients | qBittorrent |
| Libraries | Audiobookshelf, Kavita, Stump, Tandem, plain folder |
| Lookups | Open Library, Audible, AniList, Comic Vine (needs a free key) |
| Notifications | ntfy, webhook |
| Assistant (optional) | Your own model server, Claude |

**qBittorrent.** Use its Web UI address with the port it was set up with: it refuses other ports and host
names with a 401. "Download folder in qBittorrent" is the path it reports, and "The same folder in Porterr"
is where that is here. Both are the same if you mounted it under the same path.

**Libraries.** Give each one a folder of its own and create it first. Porterr doesn't create it, because a
missing folder usually means a share isn't mounted. Then add the same folder as a library in the app. Fill
in the app's address and key to have it scan right after each delivery. Kavita needs one connection for
books and one for comics.

**Tandem** takes uploads instead of a folder. It needs an admin's token and accepts up to 200 MB per book. Tick
Audiobooks to add recordings too, see below.

**Old folders.** Add one as a plain folder and turn off "Send new downloads here". It then shows up in the
library, and new torrents leave it alone.

### Layouts

Each library has a layout per type, such as `{author}/[{series}/][{number} - ]{title}/{file}.{ext}`.

- `{series|title}` takes the first that is known, and `{number:2}` writes 2 as 02.
- A part in `[square brackets]` is left out when something in it is unknown.
- The words are listed under "How layouts work" in the form.

## When it asks

Porterr delivers without asking when two sources agree: the file's tags, the torrent's name, or a lookup.
Otherwise the item waits under "Needs you" with the likely matches and the exact paths each would lead to.
A file that is already there with other contents is never overwritten unless you say so.

## Recordings for Tandem

Tandem adds a recording to an e-book it already has, so Porterr asks which one. It suggests the closest match, and
you can search all the others. Nothing is uploaded before you answer.

The question lists the audio files in the order they will play, and leaves samples and covers out. When something
looks wrong, such as a missing part or disc, two formats of the same recording, a damaged file, several books in
one torrent, or a length that doesn't fit the e-book, it says so, and you decide with the tick boxes. Tandem needs
speech-to-text set up to line up the recording with the text.

## What you already have

The Library page shows everything that is in your connected libraries, one row per title with a stub for each
library that has it. A book and its audiobook are one title, and the stubs say which library has which. Folders are
read from disk, so an app's folder shows what is in it with or without a key. Reading changes nothing. Porterr looks up
what each title is, and you can correct it.

What a connection **takes** only says what Porterr sends there. What is there already shows either way, such as comics in
a Stump that is only ticked for books. When several connections share a folder, each lists its own types. A library in
which Porterr finds nothing says so.

For audio in Tandem, open the title: it lists each recording with its name and the files it was made of, and also what
Tandem has read aloud itself from beginning to end.

Covers come from the libraries: from Tandem and Audiobookshelf as they show them, elsewhere from a picture beside the
files or inside an EPUB, CBZ or audio file. Only when no library has one does the page show the one from a lookup.
Porterr keeps small copies in `covers` in its data folder.

An app may not have noticed files in its folder, for example when they were put on a network share, which gives no
sign of it. With Audiobookshelf's address and key, Porterr says which audiobooks it doesn't show yet, and **Scan now**
has it look.

Select titles and choose **Copy or move**. You see the exact paths before anything happens.

- **Copy** leaves the originals. A library that has the title already is left out.
- **Move** deletes an original only when every copy is there and has been compared with it, byte by byte. If one
  differs or a file is in the way, nothing is deleted and Porterr says why. Only admins can move.
- Files no library takes stay where they are, such as a `.mobi` when Kavita takes `epub, pdf`, or Calibre's
  covers and `metadata.opf`. Porterr lists them.
- Moving a title into the library it is in renames its files to that library's layout.

With its address and key, Audiobookshelf also forgets the entry of what was moved, and with it how far you listened.
Moving a book out of Tandem also deletes the audio and reading positions it has for it.

**Delete** removes a title, as a book or as an audiobook, from the libraries you tick. Only admins can.

- From a folder, the files are put aside for 30 days. **Clean up** lists them under Done, where Undo brings them back.
- From Tandem they are gone for good, so Porterr asks twice. An e-book takes its audio along. A recording goes alone, and
  the e-book stays.

### Between Tandem and Audiobookshelf

A library is only offered as a target for the types that are ticked in its connection, so tick both Books and Audiobooks
where you want both.

| | To Audiobookshelf | To Tandem |
| --- | --- | --- |
| E-book | Copied as an EPUB | Uploaded |
| Audiobook | Tandem makes one M4B with chapters of its recording, which takes a few minutes | Porterr asks which e-book it belongs to |

With several recordings of a book you choose which one goes. What Tandem read aloud itself can be copied, but not moved.

Both ways work as a copy or a move. Recordings leave Tandem from version 0.11 on, and an older one hands out its e-books
only for a user name and password, which you can add to its connection.

Moving a recording into Tandem waits until Tandem has matched it with the e-book, which can take hours. If Tandem turns it
down, the originals stay where they are. If it worked, they are put aside for 30 days like deleted files, since Porterr can't
compare what Tandem made of them. Moving one out leaves you the M4B, and deletes the recording in Tandem but not the e-book.

## Cleaning up

Admins get **Clean up** on the Library page. Porterr compares what each app shows with the files and the lookups, and
suggests what to change: titles that are file names, missing or reversed authors, missing series numbers, copies of the
same title, gaps in a series, messy folders, and recordings that Tandem or Audiobookshelf could use from the other.

If you add an assistant under Connections, a language model then looks at the rest: misspelled titles, unclear ones,
and titles in the wrong library. You can also ask it for something, such as "put all
Dune books in one folder". **Reasoning effort** in its connection sets how long it thinks before it answers.

- **Nothing happens by itself.** Porterr drops ideas of the model that don't fit your libraries or that no lookup or
  file name supports, and waits for your click on each one.
- **Messy folders** are files that lie loose in a library, or in a folder named like a download. Porterr makes the folders
  that the library's layout asks for and moves the files there, with the covers and notes that belong to them. You see every
  old and new path first. It never overwrites anything, moves all files of a title or none, and Undo puts them back.
  A clear order of your own stays as it is. Audiobookshelf recognises moved files and keeps how far you listened. Stump and
  Kavita may take them for new ones.
- **Corrections** go to Audiobookshelf and Tandem through their own settings, and into the EPUB file for the others,
  since Kavita and Stump show what the file says. For anything else Porterr tells you what to do by hand.
- **A series** keeps one name for all its books, such as “Dune”. The number goes in its own field, never in the name.
- **Removed files** wait 30 days in `.porterr-removed` inside the library, and Undo brings them back. Tandem has no
  such place: a book removed there is gone, and Porterr asks twice.
- **What is sent to the model:** titles, authors, series, years and file names, never the files. With your own model server
  (anything with OpenAI's chat format, such as Ollama) that stays at home. Small models miss a lot.

To correct something yourself, open it on the Library page and tick "Change it in the apps too".

## From a phone

Install the page from Chrome's menu, then share a .torrent file or magnet link to Porterr. This needs HTTPS
with a certificate the phone trusts.

## From scripts

Create a token under Settings. Tokens can add torrents, answer questions and copy between libraries, but can't
move, delete, or change connections, users or tokens.

```bash
curl -H "Authorization: Bearer $PORTERR_TOKEN" -F file=@book.torrent -F media=book https://porterr.example/api/items
```

`GET /api/state` returns the queue. `media` is `audiobook`, `book` or `comic`.

## Icon for a dashboard

Anyone can open these without signing in, at the address of your Porterr:

| File | |
| --- | --- |
| `/icon.svg` | Follows the light or dark theme of the browser |
| `/icon-light.svg` | Always the one for light pages |
| `/icon-dark.svg` | Always the one for dark pages |

## Settings outside the page

| Variable | Default | |
| --- | --- | --- |
| `PORTERR_PUBLIC_URL` | | Address used in notification links |
| `PORTERR_DATA` | `/data` | Database, including the keys of your apps. Back this up and keep it private |
| `PORTERR_CA` | `/etc/porterr/ca.crt` if it is there | File with more certificates to trust, for apps behind your own CA |
| `PORTERR_LISTEN` | `0.0.0.0:8080` | |
| `PORTERR_LOG` | `info` | |

## Work on it

`make dev` runs both halves, `make test` the unit tests, `make e2e` the whole thing against stand-ins for
every app, and `make image` builds the container. A new connection type is one module in `src/conn` and one
line in `TYPES`: it describes its own form, so the page needs no change.
