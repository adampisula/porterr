# Porterr: design brief

_2026-12-28 · direction chosen: Tags_

## Summary

Porterr takes a torrent file or magnet link for an audiobook, book or comic, hands it to qBittorrent
under the right category, waits for it to finish, works out what it is, and copies it to every app that
should have it, in the folder layout that app expects. Radarr and Sonarr do this for films and series.

## Who uses it

One person who runs their own homelab, on desktop and phone equally. Short visits: add something, or
answer a question about something added earlier.

## Top tasks

1. Add a torrent in seconds, with the right category.
2. Answer "which book is this?" when Porterr isn't sure.
3. See that something arrived everywhere it should, or why it didn't.

## Problem

Downloads finish under names like `dune` or `[M4B] Andy Weir - Project Hail Mary`, and each app wants its
own folders and file names, so every download is sorted and renamed by hand, once per app.

## Principles

1. **Silence means it worked.** Things that need an answer come first; finished things step back.
2. **Every app is accounted for.** One download has up to three deliveries. Each shows its own state and
   can be retried alone.
3. **Show the path before touching the disk.** A review always previews the exact final paths.
4. **Never harm the torrent.** Downloads are only read, never moved, renamed or edited.

## Decided

| Topic | Decision |
| --- | --- |
| Adding | .torrent upload, magnet links, and Android sharing to the installed web page |
| Categories | `audiobooks`, `books`, `comics` in qBittorrent |
| Import | Always copy. No hardlinks |
| Naming | File tags and torrent name, then an online lookup. Confident matches import alone; the rest wait for review |
| Library folders | One folder per connection, each with its own layout template. No sharing between them |
| Old files | Left alone at first. Later: a tidy tool that proposes moves and applies only approved ones |
| Build | Rust (axum, SQLite) and SolidJS in one container, like Slipway |

## Connections

Everything Porterr talks to is a connection that is added in the web page, as in Radarr and Sonarr. Nothing
is a single fixed setting. Any number of each type can exist: two Kavitas, or a books and a comics library
in the same Kavita.

| Kind | First types | Each one has |
| --- | --- | --- |
| Download client | qBittorrent | Address, sign-in, category per media type, path mapping |
| Library | Audiobookshelf, Kavita, Stump, Tandem, plain folder | Media types it takes, folder and layout template or upload, what to do after copying |
| Lookup | Open Library, Audible, AniList, Comic Vine | Media types, priority, key if needed |
| Notification | ntfy, webhook | Events it is sent |
| Assistant | OpenAI-format server, Claude | Address, model, reasoning effort, titles per question |

- Every connection has a name, a short label of up to four letters for the queue, an on/off switch, a Test button and its own last error.
- A type describes its own settings form, so the web page needs no new screen for a new type.
- In code, each type is one module behind a shared interface. Adding a type is a new module and one line in
  the registry. Types are compiled in, as in Radarr; there are no plugins to download.
- An app nobody wrote a type for still works through "plain folder" with its own layout template.

## First libraries

| App | Takes | How |
| --- | --- | --- |
| Audiobookshelf | audiobooks | Folder |
| Kavita | books, comics | Folder; books and comics are separate libraries |
| Stump | books, comics | Folder |
| Tandem | books, recordings of its e-books | Upload with an admin token, 200 MB per book. It has no watched folder, and refuses comics. A recording belongs to an e-book, so a person picks which |

## Also settled

- Users with their own passwords: admins and members. Tokens for tools, which can add and answer but not change connections, users or tokens.
- Porterr replaces Chaptarr.
- Orange means one thing: this needs you. Nothing else uses it, focus rings included.
- Comics whose lookups share one title are not asked about when every one of them leads to the same paths.
- Completion comes from qBittorrent's API, not from watching the folder: a file's presence doesn't say it is finished.
- Copies are written under a temporary name and renamed when complete, so no app scans half a file.
- Notifications go to the existing ntfy server: needs an answer, failed, and optionally delivered.
- Light and dark, WCAG 2.2 AA, English only.
- No searching for torrents. That stays with the tracker sites and Prowlarr.

- The Library page has one row per title. A book, its audiobook and every copy are the same title; a comic is not. Dialogs that act on files say which of them they mean. Covers are the libraries' own.
- Every dialog has a button to close it in its top right corner. Esc and a click outside do the same.
- Never show nothing without a reason: a library in which nothing was found says so.
- What Porterr can find out for certain it suggests by itself. The assistant comes after that, is optional and only suggests. Each suggestion is checked by Porterr's own rules, and a person carries it out. Removed files can be brought back for 30 days, also those a person deletes on the Library page.
- Details are written into EPUB files only when someone corrects them, never into new downloads. Audio files are never changed: Audiobookshelf and Tandem keep their own details.
- Folders are chosen in the page. The compose file only mounts them, as with Radarr.

## Checks before building

- qBittorrent and the library apps run on different servers. Porterr needs the whole Media share mounted,
  and a mapping from qBittorrent's paths to its own.
- Sharing from Android needs HTTPS with a certificate the phone trusts.
