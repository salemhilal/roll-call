# Plan: a Mac app for rclip

A native Mac app around [rclip](https://github.com/yurijmikhalevich/rclip), which searches
images by what they show. You choose folders, the app keeps them indexed while it's open,
and you search them by text or by example. Everything runs on the Mac.

What it does today, and what tests each part, is in [FEATURES.md](FEATURES.md).

Status: phase 1, the spike, works, except that dragging photos out still needs a try by hand.
Phase 2 has begun: a dark window, a folder tree, Selects and galleries,
a viewer, and a right-click menu.
See [Spike results](#spike-results).

## Decisions

- **GPUI, all in Rust.** GPUI windows on the Mac are AppKit windows, so native features come
  from the `objc2` crates. Sequence's GPUI app already does this.
- **rclip as a library, not a command.** Since version 5 it's a Rust crate (MIT) with its
  indexing, search, and model code public.
- **Direct download**, outside the App Store: no sandbox, but Developer ID signing,
  notarization, and an updater.
- **Folders first, then Lightroom catalogs, then Apple Photos libraries**, each read from disk.

## Why not run the `rclip` command

From reading 5.1.5:

- It commits every 50,000 scanned files and turns WAL mode off, so searches can fail with
  "database is locked" during a large index. A small imitation of its table reproduced this
  with 5,000 uncommitted rows; WAL mode fixed it.
- Stopping it partway loses everything since the last commit.
- Every search starts a process and loads the text model again.
- Progress is terminal text, and nothing limits its CPU threads (up to 16).

## Design

One Rust binary, run two ways:

- **The app** searches in-process, on a background thread, with the text model kept loaded.
- **The indexer** is a second, lower-priority copy started with an `index` argument. It
  reports to the app in JSON lines. A crash on a bad file, or a cancellation, stays there.

**The index** is the app's own, separate from the command-line tool's. One database covers
every folder, so a search spans them all or filters to one.

**Sources.** rclip identifies images by file path. A source is a folder, a Lightroom catalog or an
Apple Photos library, which both say which files are theirs.

**Changes to rclip**, kept small and offered upstream: WAL mode, a commit every few hundred
images, a progress callback, cancellation, skipping more than what gitignore patterns say, and running
and downloading another model.

### Native features

| Feature | Approach | Risk |
| --- | --- | --- |
| Results grid, search, settings | GPUI | Low |
| Thumbnails | ImageIO, adapted from Sequence's `imageio.rs`. RAW files show the preview their camera saved, which has the look they were shot with and reads over ten times faster | Low |
| Selects and galleries | Lists of paths in `collections.json`; no photos are copied or moved | Low, but a photo moved on disk shows up blank in its gallery |
| Folder tree | Built from the best results (500 unless set otherwise): each folder counts those in it, and clicking one shows them. Folders inside the added ones appear only with results | Low |
| Rows of one height | Photos keep their shape, read from each file's header before the first results show | Low |
| Lightroom catalogs | Added like a folder. SQLite reads a copy of the catalog, never the catalog itself. The folders that hold its photos are indexed, and only the catalog's photos are found. A RAW and the JPEG beside it count as one, as in Lightroom | Low, but Lightroom could change its format |
| Hiding blank photos and duplicates | A 32 by 32 miniature, the brightness, the colors, the saliency and the size of each photo, kept in `facts.sqlite3`. The cutoffs were measured on 1,700 real photos: shots a moment apart stay, and of the same picture the one with the most pixels does | Low. Working it out takes a few minutes for 14,000 photos, once |
| More like a gallery | The average of its photos' vectors, plus twice the words' if there are any | Low, but a gallery of very different photos has little in common to find |
| Dropping photos on the window | The same, for photos from anywhere. Those that aren't in the index are read for it, and aren't added | Low |
| Dropping from Apple Photos | It promises files instead of having them, which GPUI doesn't take. A view of our own over GPUI's does (`promises.rs`), and has them written to a folder in `scratch` that's removed after the search | Medium: AppKit only allows it during a real drag, so it has no automated test |
| Rotation | Only how the app shows a photo, in `turns.json`. The files stay as they are. Exported JPEGs are turned, exported originals aren't | Low |
| Export | Copies a gallery or Selects to a new folder, as the original files or as JPEGs with the same longest side (2048 pixels unless changed; smaller photos aren't enlarged). The JPEGs are in sRGB and have no metadata, so no locations. It never writes over anything: names already taken get a number | Low |
| Folder picker | GPUI | Low |
| Reveal in Finder | `NSWorkspace` | Low: works |
| Folder watching | FSEvents, through `notify` | Low: works |
| App icon | `app/icon`, set when the app starts, because without a bundle it wouldn't have it from its files. The bundle has the same `AppIcon.icns` | Low: works |
| Full-size viewer | GPUI. It replaced Quick Look, which renders RAW files its own way, briefly shows the previous photo, and keeps its own selection | Low: works |
| Dragging files out | GPUI's `external_drag_payload` | Low: GPUI does it, but not yet tried by hand |
| Apple Photos | Like a Lightroom catalog: SQLite reads a copy of the library's database, and photos are read from the files in the library, edited ones in their edited version. If an original is only in iCloud, its smaller version here is used. Hidden, deleted and shared photos are left out, and are never indexed. Photos are shown by month and under the names they were taken with. New photos are noticed right away, and deleted ones with the next check | Medium: the app needs Full Disk Access once it's launched by itself, and Apple could change the format |

### Background indexing

- Folders are watched with FSEvents, and checked again 10 seconds after their photos stop changing (a minute for a
  Lightroom catalog itself), at most 5 minutes after they began to, and at most once a minute. Drives that
  come and go are noticed right away, and other missing folders within 30 seconds. All folders are checked at launch and every 6 hours, for changes that were missed.
  Settings (Command-,) turn watching off and set the hours.
- One folder at a time. Low Power Mode pauses indexing, unless it's asked for or Settings say otherwise. Still to do:
  pause on heat, and optionally on battery.
- Only while the app is open, and closing its window quits it. It once had a menu bar item, and could start at login, to
  index at other times too. Checking everything at launch is enough, and an app that's only there when it's asked for is
  simpler.
- Still to do: have the file watcher say what to check again, down to the folder. Now it only covers the time that the app
  is open, and any change means checking the whole source. FSEvents keeps a history, so the app could save where it got to
  and ask at launch which folders changed since, instead of checking everything. `notify` can't ask for that, so it takes
  FSEvents itself. A full check now and then would still be needed, for when the history is incomplete.
- Unplugged drives are skipped, and their photos stay in the index but out of the results. The sidebar shows such a
  source with a crossed-out drive in place of its checkbox, and says which drive to plug in. A catalog that only misses
  some of its folders stays usable. When a drive is back, its sources are searched as before and checked for changes.
- Each check drops photos that are gone from the index and from what the filters know, but only if the drive and the
  source's own folder are there to tell. Selects, galleries and rotations keep them. Clicking a missing source asks where
  it is now, and moves everything known about its photos there without reading them again.
- Removing a source forgets what's known about its photos, other than those that another source or a gallery has. With a
  catalog that can't be read, that waits until it can be, also after the app was quit.
- Results come best match first, with folders together, or with similar photos together. The last joins the two groups
  most alike until there's one (Ward's method): 0.06 s for 500 photos, 8 s for 10,000.
- Image caches hold a fixed number of photos.
- Skip iCloud files that aren't downloaded. rclip has no handling for them, so indexing
  would probably download them.

## Phases

1. **Spike.** Prove searching during indexing, warm search speed, the menu bar item, Quick
   Look, and dragging out. Measure memory.
2. **Usable app.** Folders, indexing progress, search, grid, preview.
3. **Background.** Folder watching, scheduling, and pausing in Low Power Mode (done).
4. **Polish.** Find similar, combined queries ("beach + sunset - people"), exclusions, a
   global hotkey.
5. **Release.** Signing, notarization and license notices (done, see [README.md](README.md)), and updates.
6. **Apple Photos** (done).

## Limits

- The first run downloads about 960 MB of models.
- Building needs Rust 1.99.1 or newer. rclip's prebuilt Mac version is Apple Silicon only.
- A folder doesn't include an Apple Photos library that's in it. That's a source of its own.
- A search always returns something, even with no real match, so the interface says "results"
  rather than "matches".
- The app ships the licenses of everything in it (`scripts/bundle.sh`). `cargo about` collects those of the Rust packages.
  Those of the C and C++ code inside them are in `app/bundle/licenses`, and have to be looked at when ONNX Runtime,
  libjpeg-turbo or zlib is updated. LibRaw is used under the CDDL 1.0, which requires saying where to get its source.
  The models (MIT) are downloaded with theirs.

## Spike results

Measured on 2026-12-23 on an M1 Max with 32 GB, with 6,000 photos of 1600 px cropped from
Sequence's eight sample photos. Real libraries, with bigger files and RAW, will index slower.

| Question | Result |
| --- | --- |
| Searching while indexing | No errors in 178 searches; median 32 ms, slowest 91 ms. New photos appear as they're committed |
| Search speed | About 25 to 45 ms with 6,000 photos, 60 to 70 ms with 506,000 (500,000 of them random vectors) |
| Loading the text model | 0.2 to 0.3 s, once per launch |
| Indexing speed | 6,000 photos in 20 s |
| Memory | App about 530 MB (715 MB peak), most of it the text model. Indexer 160 MB peak |
| Index size | About 0.9 KB a photo |
| Force-quitting the app mid-index | The indexer stops, what it had committed is kept, and the index passes SQLite's integrity check |
| Menu bar item | Showed, but since removed |
| Closing and reopening the window | Worked, but since then closing it quits the app |
| Quick Look | Worked, but since replaced by the app's own viewer |
| Dragging photos out | Built, not tried |

What changed because of it:

- **Index at "utility" priority, not "background".** Background managed about 27 photos a
  second against 300. Utility is as fast on an idle Mac and still ranks below apps.
- **The patched rclip passes its own unit tests** (259, one of them new). They need its
  `tests/images` and `tests/fixtures`, which the published crate leaves out.

Not tested: iCloud files that aren't downloaded, RAW and HEIC in bulk, unplugged drives, and
indexing under load from other apps.

### Trying it

```bash
cargo run --profile quick
```

Its data is in `~/Library/Application Support/io.salem.roll-call`, or in `ROLL_CALL_DATADIR`
if that's set. `roll-call bench` times searches.

| Key | Does |
| --- | --- |
| Command-F | Goes to the search field, and from there back to the photos, as Return does |
| Arrows | Move the selection, in the grid and in the viewer |
| Down and Up, in the viewer | Go into the stack, so that Left and Right stay in it, and back out |
| Space, or double-click | Opens and closes the viewer; Escape closes it too |
| Shift with an arrow | Selects more photos, or fewer |
| Command-A | Selects all of them; Escape goes back to one |
| S, or the number on a stack | Opens and closes the stack |
| B, or the box on a photo | Adds the selected photos to Selects or, if they're all there, takes them out |
| Command-C | Copies the photo itself, as a full-size JPEG turned as it's shown, or all the selected ones |
| Option-Command-C | Copies the photo's path, as in Finder |
| Command-R | Shows the photo in Finder |
| Command-[ and Command-] | Turn the photo left and right |
| V, in the viewer | Shows a color photo in black and white, and back |
| Return, Tab, Down and Up, while naming someone | Take the name, take it and go on to the next person, and choose another |

Right-clicking a photo offers Selects, copying it or its path, and Finder. Right-clicking a gallery in the sidebar offers
more like it, exporting it, and deleting it, after asking.

The "group" button has up to two layers. The first makes stacks of photos that are alike by an amount in its range,
such as 90 to 100%, and the second makes groups of those stacks, such as at 60 to 75%. Every two photos in a group are
in the range, so nothing in it is more alike than that either. A closed stack counts as all of its photos for Selects,
exporting, copying and dragging. Photos are compared by what the model sees, by their colors, or by their composition:
where the eye goes and how much space the subjects take up, from two saliency maps of Apple's Vision framework, 17 by 17
cells each (`saliency.rs`). The last two are scaled so that a percentage is about as rare as the model's (`group.rs`). Grouping takes
0.03 s for 500 photos, 0.6 s for 2,500 and 6 s for 10,000, which show ungrouped until then. Selects and galleries are grouped by the same layers, in the order their photos were
added (a thread of its own does it, so that searches don't wait). They stay lists in that order.

"Ignore" in a folder's menu leaves it out of indexing and searches. The settings list what's ignored: folders, and
patterns such as `*_framed.*` or `exports`. A pattern fits a file or a folder anywhere, unless it starts with a slash:
`*` is anything in a name, and `**/` any folders (`ignored.rs`). What's known about ignored photos is forgotten after
five minutes, or when the app next opens if it quit before that was done, so what's no longer ignored after that is
indexed again. Selects and galleries keep their photos, which the index keeps too, and a folder added as a source
inside an ignored one counts.

"people" shows who's in the photos (`faces.rs`, `people.rs`). Vision finds the faces and where their eyes, noses and
mouths are, but it has nothing public to tell whose they are. A model does that: SFace, 37 MB, which comes with OpenCV
under the Apache License. It's right for 99.4% of the pairs in "Labeled Faces in the Wild". AuraFace, seven times the
size, got 99.5% of the first 600 pairs, but took 84 ms for each face instead of 6. InsightFace's models aren't for
commercial use. Photos are read at 1600 pixels: 400 of them had 155 faces that way and 156 at 2400, and took 14 s, which
makes about 25 minutes for 43,000.

Small and unclear faces are left out, so that people in the background don't fill the pane. That isn't for accuracy: the
unclear ones among the labeled faces are told apart just as well.

Faces are joined to people by how alike they are on average, the most alike first. The limit, 0.48, would rather have
someone twice than two people as one, because a name puts the first right: the same name makes them one person. New faces
are only compared with the groups there are, so people stay who they are. Names are in `people.json`, with the places of
the faces that had them when they were given; everything else about faces is in `facts.sqlite3` and can be found again.
It all stays on the Mac.

Scans mostly don't say which way up they are, so the app finds out (`upright.rs`). The model looks at each one turned all
four ways, and a scorer picks the upright one. If it's at least 80% sure, the photo is shown, compared and searched that
way; its file stays as it is. What someone turned by hand comes first, then what the file says if a camera wrote it or
it says that the photo was turned, and only then the scorer. It was made from 2,900 photos of cameras, by the test
`trains`. On 937 scans turned by hand it settles 89%, and 99.5% of those rightly. It learns from photos turned in the
app, starting from what it was at first and only if it then does no worse, a minute after the last one. It also goes by
which way other scans in the same folder lie. What it settled stays that way.

"Hide blank" hides photos that are all black, and those of only a light table: evenly pale, but for dust and the edges.

The menu bar lists the keys, and so do tooltips in the viewer, so the window has no hints about them. The status bar
shows what's going on only while something is. A finished export stays there for 10 seconds and opens in Finder.

Shift-click selects a range and Command-click one more photo. Dragging with Shift, or from beside the photos, selects
what the rectangle touches; with Command as well, it adds to what was selected. Keys, the menu and dragging then work on
all of them, and the viewer moves among them.

The window uses one size of Iosevka, a monospaced font that's in `app/fonts` without its ligatures and rarer letters.
Blue is only for what's selected, checked or focused, and amber for work in progress and problems. Buttons are gray, and
white when they're on. `style.rs` has all the colors. Photos that change place glide there in 160 ms and new ones fade in, unless macOS is set to reduce motion.

Photos can be dragged to Selects or a gallery in the sidebar. The checkbox beside an added folder
sets whether searches look in it, even when it's inside another one that's checked. The slider sets how tall photos are, and so does pinching,
which keeps the photo under the pointer in place; both are saved in `settings.json`. The "top 500" button sets how
many photos a search finds. Any
other number can be set as `results` in that file.

`cargo test --profile quick -p roll-call` runs the app's tests, with simulated windows and keys.
