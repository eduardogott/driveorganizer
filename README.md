# Drive Organizer

A Windows desktop app (Tauri 2 + Rust) for turning a messy, years-old photo/video
dump — e.g. a 200 GB Google Drive backup of an old computer — into a clean,
compact, **searchable** family library.

The extracted Google Takeout folder *becomes* the library: it is cleaned up,
compressed in place and organised. Google Drive itself is never touched and
keeps the untouched originals.

* **Import** — reads EXIF, Google Takeout JSON sidecars (real dates, GPS and
  **people names** from Google Photos), video metadata and dates in file names.
* **Clean up** — system junk, empty files, exact duplicates, visually similar
  photos, old Photoshop/design work, tiny web graphics, cache folders, corrupt
  files. Everything goes to a **restorable trash** first.
* **Compress** — in place: photos → JPEG (EXIF, GPS, colour profile kept),
  videos → H.265 MP4. Only replaced when clearly smaller; each file at most
  once; labels follow the file when `.png` becomes `.jpg`.
* **Organize** — **people, places, events, tags**, hierarchical
  (`Brasil/Bahia/Salvador`), in bulk: by folder, by search, by suggested
  events (bursts in time) and places (GPS clusters). Fix wrong camera clocks
  in bulk.
* **Search** — `person:mom person:dad place:bahia year:2008..2012 -tag:blurry`
  (accent-insensitive: `joao` finds *João*).
* **Map** — every photo with a location, grouped and shown by its best
  photo; your places as pins; "Show visible in Library". Photos without GPS
  get a location by selecting them and clicking the map (or one of your
  places, which also labels them). Map tiles come from OpenStreetMap / Esri
  and need an internet connection; nothing about your photos is sent.
* **People with birth dates** — `person:joao age:5` finds João at five;
  `age:0..2` finds any baby photo.
* **library.sqlite** at the top of the library folder holds every file's date,
  people (with birth dates), places, events, tags, rating and notes — a plain
  SQLite database, readable without this app.

## Download (Windows)

Every push builds the app on GitHub: open the repository's **Actions** tab →
latest **Windows build** run → **Artifacts** → `DriveOrganizer-windows`.
Unzip anywhere and double-click **Drive Organizer.exe** — nothing to install;
ffmpeg is included. (Tagging a commit `v1.0.0` also publishes it under **Releases**.)

First start: Windows SmartScreen may warn because the app is not signed —
*More info → Run anyway*.

## Suggested workflow

1. **Takeout** — at takeout.google.com select *Drive*, `.zip`, 50 GB parts.
   Extract **all parts into one folder** on the SSD.
2. **Import & scan** — add that folder. The first scan of 200 GB mostly reads
   the disk (hashing + thumbnails); later scans only look at what changed.
3. **Clean up** — *System & junk* → *Empty* → *Exact duplicates* (one click) →
   review *Design & Photoshop*, *Tiny images*, *Cache folders* → *Similar
   photos*. Then *Empty trash*.
4. **Compress** — start with a small batch (e.g. query `year:2005`), look at a
   few photos, then run it for everything. Replaced originals wait in
   `.organizer-originals` until you click *Delete them* (or untick “keep
   originals” to delete as you go — they are still on Drive).
   Rough space needed while keeping originals: about half the size of what you
   compress.
5. **Organize** — biggest wins first:
   * *By folder*: old backups are already grouped (“Natal 2008”) → one click per folder.
   * *Suggested events* and *Suggested places*.
   * *People*: select photos in the Library and type names.
   * Searches like `is:untagged`, `-has:people`, `-has:event`, `datesrc:mtime`.
   * Wrong camera clock? Select those photos (e.g. `camera:"DSC-W1" year:2003`)
     → *Fix dates* → `+1y`, `-3h`, `+1y2d`.

## Building it yourself

Only needed to change the code. Windows (PowerShell):

```powershell
winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install Rustlang.Rustup
winget install OpenJS.NodeJS.LTS
winget install Gyan.FFmpeg
npm install
npm run dev      # run from source
npm run build    # installer in target\release\bundle
```

macOS/Linux work too (Linux needs the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)).

### Command-line companion

`organizer-cli.exe` (included in the download) uses the same catalog:

```
organizer-cli scan "D:\Takeout"
organizer-cli cleanup
organizer-cli compress year:2005
organizer-cli search "person:joao year:2010"
```

The catalog lives in `%APPDATA%\com.driveorganizer.app` (`--data DIR` or
`ORGANIZER_DATA` to change; the app honours `ORGANIZER_DATA` too).

## library.sqlite

Written at the top of each library folder after every scan, after compressing
and when the app closes (built in a temp file, then swapped in). It is a plain
SQLite database — open it with [DB Browser for SQLite](https://sqlitebrowser.org),
Python's `sqlite3`, DBeaver, etc.

| Table / view | Contents |
|---|---|
| `files` | `path` (relative to this folder), `kind`, `size`, `blake3`, `original_size` / `original_blake3` (compressed files: the original kept on Drive), `taken_at` (`YYYY-MM-DD HH:MM:SS`, local camera time), `date_source`, `lat`, `lon`, `location_source` (camera/manual), `camera`, `width`, `height`, `duration`, `rating`, `favorite`, `notes` |
| `labels` | `kind` (person/place/event/tag), `name`, `full_name` (`Brasil/Bahia/Salvador`), `parent_id`, `birth_date`, `lat`, `lon`, `start_at`, `end_at`, `notes` |
| `file_labels` | `file_id`, `label_id` |
| `photos` (view) | `files` plus `people`, `places`, `events`, `tags` as text |
| `people_in_photos` (view) | one row per person per file, with `age` |
| `info` | format version, generation time |

```sql
-- every photo of Vovó when she was over 80
SELECT path, taken_at, age FROM people_in_photos WHERE person = 'Vovó' AND age > 80;
-- photos with both João and Maria
SELECT path FROM photos WHERE people LIKE '%João%' AND people LIKE '%Maria%';
```

## Search language

| Query | Meaning |
|---|---|
| `person:mom` `person:"Tia Ana"` | person (several terms = all of them in the photo) |
| `person:mom\|dad` | either |
| `person:joao age:5` `age:3..6` `age:>=80` | age of the person in the photo (needs a birth date: `1950`, `1950-03` or `1950-03-21`); without `person:` = anyone pictured |
| `place:bahia` `event:"Natal 2008"` `tag:praia*` | labels; parents include children; `*` prefix; `person:*` any |
| `-tag:blurry` | exclude |
| `year:2008` `year:2005..2009` `date:2009-12-24..2010-01-02` `before:2000` `after:2015-06` `month:dez` | dates |
| `type:photo\|video\|raw\|design` `ext:mov` `camera:canon` | file properties |
| `has:gps\|date\|people\|place\|event\|tag\|notes` `no:people` | presence / absence |
| `is:fav` `is:dup` `is:untagged` `is:portrait` `is:trashed` `is:uncompressed` | states |
| `rating:>=4` `size:>20mb` `width:>3000` | comparisons |
| `bbox:south,west,north,east` `is:pinned` `-has:gps` | inside a map rectangle / location set by you / no location |
| `near:-12.97,-38.50,5` | within 5 km |
| `path:"Fotos antigas"` `name:IMG_*` `datesrc:mtime` | folder, file name, date source |
| `sort:date` `sort:-size` `sort:random` | order (default newest first) |
| `praia natal` | free words: path, notes, camera, label names |

## Project layout

```
crates/core/      the engine (no GUI): catalog, scanner, metadata, cleanup,
                  labels, clustering, search language, compression, library.sqlite, CLI
src-tauri/        Tauri shell: commands, background jobs, asset protocol
ui/               the interface (plain HTML/CSS/JS, no build step)
```

`cargo test -p organizer-core` runs the unit tests.

## Notes & limitations

* Dates are stored as the camera's local time (EXIF has no time zone).
  Google sidecar timestamps are UTC, so they may be a few hours off.
* Not decoded natively (thumbnails via ffmpeg instead): HEIC/HEIF/AVIF.
  RAW files use their embedded JPEG preview.
* PNGs with transparency, GIFs, HEIC and RAW files are never re-compressed.

## Roadmap ideas

* On-device **face detection + clustering** (ONNX models) to suggest people.
* **Semantic search** with CLIP embeddings (“birthday cake”, “praia ao pôr do sol”).
* Map view and offline reverse geocoding for place names.
