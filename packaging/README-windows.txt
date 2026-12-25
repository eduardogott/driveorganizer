Drive Organizer
===============

Nothing to install. Keep this folder together and double-click
"Drive Organizer.exe".

First start: Windows may say "Windows protected your PC" because the app is
not signed with a paid certificate. Click "More info" -> "Run anyway".
(If Windows ever asks for WebView2, it is a free Microsoft component that
Windows 10/11 already include.)

The "ffmpeg" folder is used for video thumbnails, video dates and video
compression. Leave it next to the .exe.

Your catalog (labels, thumbnails) is stored in
  %APPDATA%\com.driveorganizer.app
and everything is also written to library.sqlite at the top of your library
folder, a standard SQLite database readable without this app.

Workflow
  1. Import & scan   - add the folder where you extracted the Takeout
  2. Clean up        - junk, duplicates, old design files -> trash (restorable)
  3. Compress        - shrink photos/videos in place; replaced originals wait
                       in .organizer-originals until you delete them
  4. Organize        - folders, events, places, people
  5. Review          - one photo at a time: people, place, event, date, notes
  6. Re-file         - Organize > Re-file folders: Year\Month (Event) folders,
                       Unknown date\..., Other files\... (preview first; undoable)
  7. Library         - search, e.g.  person:mom year:2005..2008 origin:scanner
                       (press ? in the app for the full search help)

organizer-cli.exe does the same from a terminal (run it without arguments
for help).
