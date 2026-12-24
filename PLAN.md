# Plan: a Mac app for rclip

A native Mac app around [rclip](https://github.com/yurijmikhalevich/rclip), which searches
images by what they show. You choose folders, the app keeps them indexed in the background,
and you search them by text or by example. Everything runs on the Mac.

Status: phase 1 (the spike). What it finds goes in [Spike results](#spike-results).

## Decisions

- **GPUI, all in Rust.** GPUI windows on the Mac are AppKit windows, so native features come
  from the `objc2` crates. Sequence's GPUI app already does this.
- **rclip as a library, not a command.** Since version 5 it's a Rust crate (MIT) with its
  indexing, search, and model code public.
- **Direct download**, outside the App Store: no sandbox, but Developer ID signing,
  notarization, and an updater.
- **Folders first, Apple Photos later.**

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
- **The indexer** is a second, low-priority copy started with an `index` argument. It
  reports to the app in JSON lines. A crash on a bad file, or a cancellation, stays there.

**The index** is the app's own, separate from the command-line tool's. One database covers
every folder, so a search spans them all or filters to one.

**Sources.** rclip identifies images by file path, but Apple Photos items have library IDs.
Each result belongs to a source (a folder now, Photos later), so the interface doesn't
change when Photos arrives.

**Changes to rclip**, kept small and offered upstream: WAL mode, a commit every few hundred
images, a progress callback, and cancellation.

### Native features

| Feature | Approach | Risk |
| --- | --- | --- |
| Results grid, search, settings | GPUI | Low |
| Thumbnails | ImageIO, adapted from Sequence's `imageio.rs` | Low |
| Folder picker | GPUI | Low |
| Reveal in Finder, launch at login | `NSWorkspace`, `SMAppService` | Low |
| Folder watching | FSEvents | Low |
| Menu bar item | `NSStatusItem` with a native menu | Low to medium: the app must run with no windows |
| Quick Look | `QLPreviewPanel` | Medium: it finds its controller through the responder chain, which GPUI owns |
| Dragging files out | `NSDraggingSession` | Medium: it starts from GPUI's view during a mouse event |
| Apple Photos | PhotoKit | Medium: permissions and iCloud originals |

If Quick Look proves awkward, the fallback is a preview drawn in GPUI.

### Background indexing

- Watch folders with FSEvents and re-index after a short quiet period, with a full check at
  launch and daily for missed changes.
- One folder at a time. Pause on Low Power Mode or heat, and optionally on battery.
- Skip unplugged drives and keep their results.
- Skip iCloud files that aren't downloaded. rclip has no handling for them, so indexing
  would probably download them.

## Phases

1. **Spike.** Prove searching during indexing, warm search speed, the menu bar item, Quick
   Look, and dragging out. Measure memory.
2. **Usable app.** Folders, indexing progress, search, grid, preview.
3. **Background.** Folder watching, scheduling, pause rules, launch at login.
4. **Polish.** Find similar, combined queries ("beach + sunset - people"), exclusions, a
   global hotkey.
5. **Release.** Signing, notarization, updates, license notices.
6. **Apple Photos.** PhotoKit as a second source.

## Limits

- The first run downloads about 960 MB of models.
- Building needs Rust 1.99.1 or newer. rclip's prebuilt Mac version is Apple Silicon only.
- rclip skips Apple Photos libraries by default.
- A search always returns something, even with no real match, so the interface says "results"
  rather than "matches".
- License notices to ship: rclip and the models (MIT), ONNX Runtime, and LibRaw (CDDL 1.0,
  which requires saying where to get its source).

## Spike results

Not yet run.
