# Porterr

Give it a torrent of an audiobook, book or comic. It sends it to qBittorrent under the right category, waits
for it, works out what it is, and copies it into every library app that wants it, in the folders and file
names that app expects. When it isn't sure what something is, it asks.

Downloads are only ever read, so torrents keep seeding.

## Start it

Porterr needs to see two folders: the one qBittorrent downloads into, and the one that holds your libraries.

```bash
mkdir -p porterr/data && cd porterr     # with compose.yaml and .env.example from this repo
cp .env.example .env                    # set DOWNLOADS_DIR and MEDIA_DIR
docker compose up -d
```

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

**qBittorrent.** Use its Web UI address with the port it was set up with: it refuses other ports and host
names with a 401. "Download folder in qBittorrent" is the path it reports, and "The same folder in Porterr"
is where that is here, usually under `/downloads`.

**Libraries.** Give each one a folder of its own and create it first. Porterr doesn't create it, because a
missing folder usually means a share isn't mounted. Then add the same folder as a library in the app. Fill
in the app's address and key to have it scan right after each delivery. Kavita needs one connection for
books and one for comics.

**Tandem** takes uploads instead of a folder. It needs an admin's token and accepts up to 200 MB per book.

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

## What you already have

The Library page shows everything that is in your connected libraries, one row per title with a stub for each
library that has it. Folders are read from disk, so an app's folder shows what is in it with or without a key.
Reading changes nothing. Porterr looks up what each title is, and you can correct it.

Select titles and choose **Copy or move**. You see the exact paths before anything happens.

- **Copy** leaves the originals. A library that has the title already is left out.
- **Move** deletes an original only when every copy is there and has been compared with it, byte by byte. If one
  differs or a file is in the way, nothing is deleted and Porterr says why. Only admins can move.
- Files no library takes stay where they are, such as a `.mobi` when Kavita takes `epub, pdf`, or Calibre's
  covers and `metadata.opf`. Porterr lists them.
- Moving a title into the library it is in renames its files to that library's layout.

Audiobookshelf lists moved books as missing until you remove them there. Tandem only hands out files for a user
name and password, so add those to its connection to copy from it. Moving a book out of Tandem also deletes the
audio and reading positions it has for it.

## From a phone

Install the page from Chrome's menu, then share a .torrent file or magnet link to Porterr. This needs HTTPS
with a certificate the phone trusts.

## From scripts

Create a token under Settings. Tokens can add torrents, answer questions and copy between libraries, but can't
move, or change connections, users or tokens.

```bash
curl -H "Authorization: Bearer $PORTERR_TOKEN" -F file=@book.torrent -F media=book https://porterr.example/api/items
```

`GET /api/state` returns the queue. `media` is `audiobook`, `book` or `comic`.

## Settings outside the page

| Variable | Default | |
| --- | --- | --- |
| `PORTERR_PUBLIC_URL` | | Address used in notification links |
| `PORTERR_DATA` | `/data` | Database, including the keys of your apps. Back this up and keep it private |
| `PORTERR_CA` | | File with more certificates to trust, for apps behind your own CA |
| `PORTERR_LISTEN` | `0.0.0.0:8080` | |
| `PORTERR_LOG` | `info` | |

## Work on it

`make dev` runs both halves, `make test` the unit tests, `make e2e` the whole thing against stand-ins for
every app, and `make image` builds the container. A new connection type is one module in `src/conn` and one
line in `TYPES`: it describes its own form, so the page needs no change.
