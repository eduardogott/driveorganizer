# Drive Organizer

A desktop app (Tauri 2 + Rust) for turning a messy, years-old photo/video dump
— for example a 200 GB Google Drive backup of an old computer — into a clean,
compact, **searchable** family archive.

* **Import** a Google Takeout (or any folder). Reads EXIF, Google Takeout JSON
  sidecars (real dates, GPS and **people names** from Google Photos), video
  metadata (ffprobe) and dates in file names (`IMG_20150812_143000`, WhatsApp…).
* **Clean up**: system junk (Thumbs.db, `._` files…), empty files, exact
  duplicates (BLAKE3), visually similar photos (perceptual hash), old Photoshop /
  design work, tiny web graphics, cache folders, corrupt files. Everything goes
  to a **reversible trash** first.
* **Organize** with four kinds of labels — **people, places, events, tags** —
  hierarchical (`Brasil/Bahia/Salvador`), in bulk: by folder, by search result,
  by suggested events (bursts of photos in time) and suggested places (GPS
  clusters).
* **Search** with a small query language:
  `person:mom person:dad place:bahia year:2008..2012 -tag:blurry has:gps sort:date`
  (accent-insensitive: `joao` finds *João*).
* **Compact export**: an organised copy (`2008/2008-12 Natal/IMG_0001.jpg`)
  re-encoded as JPEG / H.265, metadata preserved, plus **one `library.json`**
  at the top of the folder holding every file's date, people, places, events,
  tags, rating and notes, so the work is never locked into this app.

Originals are never modified, and Google Drive is never touched. The catalog (SQLite) and thumbnails live in the
app data folder.

## The plan (suggested workflow)

1. **Takeout** — at takeout.google.com select *Drive* (and *Google Photos* if
   used), `.zip`, 50 GB parts. Extract **all parts into one folder** on a fast disk.
2. **Import & scan** — add that folder. The first scan of 200 GB is mostly disk
   reading (hashing + thumbnails); later scans are incremental.
3. **Clean up** — in this order: *System & junk* → *Empty* → *Exact duplicates*
   (one click) → review *Design & Photoshop*, *Tiny images*, *Cache folders* →
   *Similar photos* (bursts, resized copies). Then *Empty trash* (this only
   deletes from the local Takeout copy; Drive keeps everything).
4. **Organize** — the biggest wins first:
   * *By folder*: old backups are already grouped (“Natal 2008”) → one click per folder.
   * *Suggested events*: names bursts of photos.
   * *Suggested places*: names GPS clusters; then “auto-tag near named places”.
   * *People*: select photos in the Library (Shift/Ctrl-click, or a search +
     “Select all results”) and type names. Imported Google Photos names are
     already there.
   * Useful searches: `is:untagged`, `-has:people`, `-has:event`, `datesrc:mtime`
     (photos whose date is only the file time — fix those with *edit date*).
   * Camera clock was wrong? Select those photos (e.g. `camera:"PowerShot A520" year:2003`)
     and use *Fix dates → Shift* (`+1y`, `-3h`, `+1y2d`).
5. **Compact export** — pick a destination outside the scanned folder. Re-run
   any time; only new/changed files are processed. After more labelling,
   *Only update library.json* rewrites the library file without re-encoding.

## Running it

### Windows (the main target)

One-time setup, in PowerShell:

```powershell
winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install Rustlang.Rustup
winget install OpenJS.NodeJS.LTS
winget install Gyan.FFmpeg
```

Close and reopen the terminal (so the new PATH is picked up), then in the project folder:

```powershell
npm install          # installs the Tauri CLI
npm run dev          # run the app (first build takes a few minutes)
npm run build        # makes an installer in target\release\bundle\ (msi / nsis)
```

WebView2 is already part of Windows 10/11. ffmpeg is optional but needed for
video thumbnails, video dates and video compression.

### macOS / Linux

Same `npm` commands. Install ffmpeg (`brew install ffmpeg` / `apt install ffmpeg`)
and, on Linux, `libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev libxdo-dev build-essential`
(see the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)).

### Command-line companion

The same engine is available headless — handy for the very first long scan:

```sh
cargo run --release -p organizer-core --bin organizer-cli -- scan "/path/to/Takeout"
cargo run --release -p organizer-core --bin organizer-cli -- cleanup
cargo run --release -p organizer-core --bin organizer-cli -- search 'person:joao year:2010'
cargo run --release -p organizer-core --bin organizer-cli -- export "/path/to/Family Photos"
```

It uses the app's catalog by default (on Windows `%APPDATA%\com.driveorganizer.app`;
`--data DIR` or `ORGANIZER_DATA` to change); the app honours `ORGANIZER_DATA` too.

## library.json

Written at the top of the export folder after every export:

```json
{
  "format": "drive-organizer-library", "version": 1, "generated_at": "2026-12-21T10:00:00",
  "labels": [ { "id": 7, "kind": "place", "name": "Salvador", "path": ["Brasil", "Bahia", "Salvador"], "lat": -12.97, "lon": -38.5, "files": 4 } ],
  "files": [ {
      "path": "2011/2011-01 Viagem Bahia/IMG_1.jpg",
      "original": "Fotos/Viagem Bahia/IMG_1.jpg",
      "blake3": "dd17c8…", "taken_at": "2011-01-01T10:00:00", "date_source": "exif",
      "lat": -12.971, "lon": -38.501, "camera": "Canon PowerShot A520", "width": 1200, "height": 900,
      "rating": 0, "favorite": false, "notes": "…",
      "people": ["Vovó Maria"], "places": ["Brasil/Bahia/Salvador"], "events": ["Viagem Bahia 2011"], "tags": ["praia"]
  } ]
}
```

`path` is relative to the folder containing `library.json`, so the folder can
be moved or copied anywhere (another disk, a NAS, a relative's computer).

## Search language

| Query | Meaning |
|---|---|
| `person:mom` `person:"Tia Ana"` | person (several terms = all of them in the photo) |
| `person:mom\|dad` | either |
| `place:bahia` `event:"Natal 2008"` `tag:praia*` | labels; parents include children; `*` prefix; `person:*` any |
| `-tag:blurry` | exclude |
| `year:2008` `year:2005..2009` `date:2009-12-24..2010-01-02` `before:2000` `after:2015-06` `month:dez` | dates |
| `type:photo\|video\|raw\|design` `ext:mov` `camera:canon` | file properties |
| `has:gps\|date\|people\|place\|event\|tag\|notes` `no:people` | presence / absence |
| `is:fav` `is:dup` `is:untagged` `is:portrait` `is:trashed` | states |
| `rating:>=4` `size:>20mb` `width:>3000` | comparisons |
| `near:-12.97,-38.50,5` | within 5 km |
| `path:"Fotos antigas"` `name:IMG_*` `datesrc:mtime` | folder, file name, date source |
| `sort:date` `sort:-size` `sort:random` | order (default newest first) |
| `praia natal` | free words: path, notes, camera, label names |

## Project layout

```
crates/core/      the engine (no GUI): catalog, scanner, metadata, cleanup,
                  labels, clustering, search language, export, library.json, CLI
src-tauri/        Tauri shell: commands, background jobs, asset protocol
ui/               the interface (plain HTML/CSS/JS, no build step)
```

`cargo test -p organizer-core` runs the unit tests.

## Notes & limitations

* Dates are stored as the camera's local time (EXIF has no time zone).
  Google sidecar timestamps are UTC, so they may be a few hours off.
* Not decoded natively (thumbnails via ffmpeg instead): HEIC/HEIF/AVIF.
  RAW files use their embedded JPEG preview.
* PNGs with transparency, GIFs, HEIC and RAW are copied as-is on export.
* The library file describes one export folder; if you export to a second
  place, the newest export is the one the catalog remembers.

## Roadmap ideas

* On-device **face detection + clustering** (ONNX models) to suggest people.
* **Semantic search** with CLIP embeddings (“birthday cake”, “praia ao pôr do sol”).
* Map view and offline reverse geocoding for place names.
