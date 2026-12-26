# Bug list

From a review of the whole app on 2026-12-26. Bugs come first, then changes to types and structure that would prevent
some of them. Take an item out, or check it off, in the commit that settles it.

**Confirmed** means a throwaway test showed it. The others come from reading the code.

## Bugs

### Fix first

- [ ] **1. Two running copies overwrite each other's galleries.** Confirmed. Each copy loads `collections.json` once and
  saves its whole list with every change, so the last one to save wins. Settings, sources and rotations are saved the same
  way. A second copy also deletes the first one's `scratch` folder as it opens (`Library::open`), and both can run an
  indexer at once. Without the menu bar item it takes starting the program twice, such as from a terminal.
  *Fix:* take a lock in the data folder at startup. A second copy brings the first one's window forward and quits.
- [x] **2. A failed start is permanent.** Fixed in `aaec2fd`. When the models couldn't be downloaded, the search thread ended,
  and nothing was searched or indexed until the app was restarted.

### Wrong results

- [ ] **3. Edited photos keep their old thumbnail and shape.** Confirmed. `Images::get` and `Library::measure` go by the
  path only, and so does `measured` in `search_thread`. A crop made in another app doesn't show, even once the photo has
  been indexed again, and that can last until the app restarts.
  *Fix:* the photo cache below, or forget a photo's image and size when it changes.
- [ ] **4. A photo that can't be read once counts as unreadable until it changes.** Confirmed with file permissions.
  `FactsDb::facts` keeps a width of 0 for it. The filters, and grouping by color or composition, then ignore it. iCloud
  photos that aren't downloaded take the same path, so downloading them later doesn't help.
  *Fix:* don't keep anything for those, as `upright::missing` does, nor for errors that can pass.
- [ ] **5. "More like this" breaks after a moved source is located.** Confirmed. `Library::finish_move` changes the paths
  everywhere but in `query.like`, so the current search looks for the photos where they were. `Update::Catalog` leaves it
  out too, when Apple Photos has a new file for an edited photo.

### Smaller

- [ ] **6. One damaged file keeps the app from opening.** Confirmed. With a damaged `folders.json`, `collections.json` or
  `turns.json`, the app quits and says why only on stderr. Not saving over the file is right.
  *Fix:* say it in a dialog, with the file's name.
- [ ] **7. What's known about removed sources may never be forgotten.** Confirmed. `Source::indexed` takes a catalog
  without photos for one that hasn't been read, which cleaning up waits for. `is_forgetting_due` isn't saved either, so
  quitting before it's done drops it.
- [ ] **8. Errors in the status line last too long, or not long enough.** Confirmed for the first. A search's error stays
  after the next search works. "Couldn't index X" is gone as soon as the next source starts.
- [ ] **9. Deleting a gallery can silently do nothing.** `delete_gallery` finds it by its whole contents, so it stays if it
  changes while the question is open.
- [ ] **10. Comparing compositions ignores the last 2 of 578 values.** Confirmed. `order::dot` leaves out what doesn't fill
  a group of 16. It hardly matters today, but would for shorter features.
- [ ] **11. Quitting stops an export partway, without asking.** Closing the window does too, now that it quits the app. The
  photos copied so far stay in the folder.

## Stronger types

- [ ] **A `Status` instead of `index_status: String`**, which is compared with `UP_TO_DATE` and `PAUSED`, with what's going
  on apart from each source's last error. Fixes 8. `EngineState` already does this for the models.
- [ ] **`Turns` instead of `u8`** for quarter turns. The arithmetic is spread over `library.rs`, `thumbs.rs`, `upright.rs`
  and `facts.rs`, and what's in `turns.json` isn't checked.
- [ ] **Catalogs that are `Unread` or `Read`**, instead of one that's empty until it's read. Fixes the first half of 7.
- [ ] **A `GalleryId`** instead of an index (`View::Gallery`, the menus) or a copy of the gallery. Fixes 9.
- [ ] **Grouped results as an enum.** `Found` has `photos` and `places` side by side, and comparing their lengths tells
  whether they're grouped.
- [ ] **A number type for each kind of request**: searches, collections and copies are all `u64`.
- [ ] **`SourcePath` and `PhotoPath`.** Sources, folders and photos are all `String`, so swapping `from` and `to`, or a
  folder and its source, compiles. Last: it touches nearly every file and fixes nothing today.

## Abstractions

- [ ] **A photo cache** with sizes and the three sizes of images, by path and when the file changed. Fixes 3, and replaces
  the loops over `thumbs`, `large` and `full`.
- [ ] **An `Indexing` struct** taken out of `Library`: the queue, the process, the moves, and the flags about them.
  `Library` has over 50 fields, and this part has the most complicated states.
- [ ] **One worker that runs only the newest request.** `search_thread` and `grouping_thread` have the same loop.
- [ ] **One way to read photos on several threads.** `FactsDb::facts` and `upright::look_at` do the same.

## Order

1, then the photo cache and `Status`, which fix bugs as well as tidying up. Then 4 and 5, which are small.
