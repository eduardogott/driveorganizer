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
  photos (worse copies — WhatsApp, no camera data, lower resolution — are
  pre-marked, never removed by themselves), old Photoshop/design work, tiny web
  graphics, cache folders, corrupt files. Everything goes to a **restorable
  trash** first.
* **Compress** — in place: photos → JPEG (EXIF, GPS, colour profile kept),
  videos → H.265 MP4. Only replaced when clearly smaller; each file at most
  once; labels follow the file when `.png` becomes `.jpg`.
* **Organize** — **people, places and events**, hierarchical
  (`Brasil/Bahia/Salvador`), in bulk: by folder, by search, by suggested
  events (bursts in time) and places (GPS clusters). Fix wrong camera clocks
  in bulk.
* **Review** — one photo at a time, keyboard first: people (with your recent
  names one click away), place, event, date, origin, notes, location; Enter =
  save & next, Ctrl+D = copy the previous photo's people/place/event,
  *Apply to next…* for a run of photos from the same day. Queues: not reviewed
  yet, unknown date, scanned prints… or any search.
* **Facts, not opinions** — no tags, stars or favourites: what is stored is
  who, where, when and what happened, plus what the file itself records:
  camera, lens, exposure (ISO, shutter, aperture, focal length), altitude,
  video codec/fps, and the **origin** (camera, phone, WhatsApp, scanned print,
  screenshot, edited, downloaded) detected from the file name and camera data —
  correct it by hand if needed. Scanned prints are flagged so their EXIF date
  (the day of the scan) isn't taken for the photo's.
* **Re-file folders** — once organised, one click moves everything into a
  layout that makes sense without the app: `2008\2008-12 Natal 2008\` (events),
  `2008\2008-07\` (other dated photos), `1985\` / `1980s\` (approximate dates),
  `Unknown date\<old folder>\` (until dated) and `Other files\<old folder>\`
  (documents, design work). Preview first; labels follow the files; each
  file's old path (= its place on Google Drive) is kept and searchable with
  `was:`; re-running only moves what changed; the last re-file can be undone.
* **Deleting** — junk spotted while reviewing: *Delete* (Ctrl+Delete) moves it
  to the trash and goes to the next photo, with Undo. Files deleted (or moved)
  in Explorer: *Clean up → Deleted from disk → Check for deleted files*, then
  *Forget* — labels of a file that was only moved/renamed carry over to it.
* **Approximate dates** — for old prints: `1985`, `1985-06` or `1980s`
  (shown as `~1985`, searchable with `is:approx`).
* **Search** — `person:mom person:dad place:bahia year:2008..2012 -event:natal*`
  (accent-insensitive: `joao` finds *João*).
* **Map** — every photo with a location, grouped and shown by its best
  photo; your places as pins; "Show visible in Library". Photos without GPS
  get a location by selecting them and clicking the map (or one of your
  places, which also labels them). Map tiles come from OpenStreetMap / Esri
  and need an internet connection; nothing about your photos is sent.
* **People with birth dates** — `person:joao age:5` finds João at five;
  `age:0..2` finds any baby photo.
* **library.sqlite** at the top of the library folder holds everything —
  people (with birth dates), places, events, notes, dates and their precision,
  origin, camera facts, SHA-256 checksums, the original's name/size/checksum
  and how each file was compressed, plus a history of scans, compressions and
  trash — a plain SQLite database, readable without this app. Next to it:
  `library.sqlite.sha256` and a dated copy per day in `.organizer-backups`
  (last 30 days).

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
   * *People*: select photos in the Library and type names — or go through
     them in **Review**, one by one.
   * Searches like `is:untagged`, `-has:people`, `-has:event`, `datesrc:mtime`,
     `origin:scanner`, `is:unreviewed`.
   * Wrong camera clock? Select those photos (e.g. `camera:"DSC-W1" year:2003`)
     → *Fix dates* → `+1y`, `-3h`, `+1y2d`.
6. **Re-file** — *Organize → Re-file folders*. Before the first run, label
   meaningful old folders (“Natal 2008”) as events in *By folder* — the
   preview lists the ones that would otherwise only survive as the old path.
   Afterwards, date the photos in `Unknown date` (Review → *Unknown date*)
   and re-file again whenever you like.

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
organizer-cli show 123            # everything known about file 123
organizer-cli date 123 1980s      # partial dates: 1985, 1985-06, 1980s
organizer-cli history             # scans, compressions, trash…
organizer-cli refile-plan         # where re-filing would move files
organizer-cli refile              # …do it   (undo-refile puts it back)
organizer-cli forget-gone         # drop files deleted outside the app (after a scan)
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
| `files` | `path` (relative to this folder), `original_path` (where it was in the Takeout = on Google Drive, once re-filed), `kind`, `size`, `sha256`, `blake3`; for compressed files `original_name`, `original_size`, `original_sha256`, `original_blake3` (the original kept on Drive) and `compression` (how); `taken_at` (`YYYY-MM-DD HH:MM:SS`, local camera time), `date_precision` (exact/day/month/year/decade/unknown), `date_text` (`1985`, `1980s`…), `date_source`; `origin`, `origin_source` (detected/manual); `lat`, `lon`, `altitude`, `location_source` (camera/manual); `camera`, `make`, `model`, `lens`, `software`, `iso`, `exposure_s`, `f_number`, `focal_mm`; `width`, `height`, `duration`, `video_codec`, `fps`, `audio_codec`; `notes`; `added_at`, `reviewed_at`, `edited_at` |
| `labels` | `kind` (person/place/event), `name`, `full_name` (`Brasil/Bahia/Salvador`), `parent_id`, `birth_date`, `lat`, `lon`, `start_at`, `end_at`, `notes` |
| `file_labels` | `file_id`, `label_id` |
| `history` | `at`, `action` (scan/compress/refile/trash/restore/empty-trash), `details` (JSON: counts, settings, app version) |
| `photos` (view) | `files` plus `people`, `places`, `events` as text |
| `people_in_photos` (view) | one row per person per file, with `age` |
| `info` | format version, generation time, counts, last scan |

`library.sqlite.sha256` (`sha256sum -c` format) holds the file's checksum, and
`.organizer-backups/library-YYYY-MM-DD.sqlite` keeps the last 30 days. With
per-file SHA-256 and original names recorded, the folder is ready to be
mirrored to cloud storage (e.g. S3) later and verified there.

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
| `place:bahia` `event:"Natal 2008"` `event:natal*` | labels; parents include children; `*` prefix; `person:*` any |
| `-event:natal*` | exclude |
| `year:2008` `year:2005..2009` `date:2009-12-24..2010-01-02` `before:2000` `after:2015-06` `month:dez` | dates |
| `type:photo\|video\|raw\|design` `ext:mov` `camera:canon` | file properties |
| `origin:camera\|phone\|whatsapp\|scanner\|screenshot\|edited\|download\|unknown` | where the file came from |
| `iso:>=800` `f:1.8` `f:2..4` `focal:50` `lens:"50mm"` `codec:hevc` | recorded camera settings |
| `has:gps\|date\|people\|place\|event\|notes\|exif\|lens` `no:people` | presence / absence |
| `is:dup` `is:untagged` `is:portrait` `is:trashed` `is:uncompressed` | states |
| `is:unreviewed` `is:reviewed` `is:approx` `is:edited` `is:scan` | review state, approximate date, changed by you, scanned print |
| `size:>20mb` `width:>3000` | comparisons |
| `bbox:south,west,north,east` `is:pinned` `-has:gps` | inside a map rectangle / location set by you / no location |
| `near:-12.97,-38.50,5` | within 5 km |
| `path:"Fotos antigas"` `name:IMG_*` `datesrc:mtime` | folder, file name, date source |
| `was:"Natal 2008"` | the folder a file was in before re-filing |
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

* Offline reverse geocoding for place names.
* Mirror the library to cloud storage (S3) with checksum verification.
