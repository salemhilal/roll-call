# Bug list

From a review of the whole app on 2026-12-26. Bugs come first, then changes to types and structure that would prevent
some of them. Take an item out, or check it off, in the commit that settles it.

**Confirmed** means a throwaway test showed it. The others come from reading the code.

## Bugs

### Fix first

- [x] **1. Two running copies overwrite each other's galleries.** Won't fix. It takes starting the program twice, which
  is unlikely without the menu bar item, and a bundled app normally only runs once. Each copy loads `collections.json`
  once and saves its whole list with every change, so the last one to save wins.
- [x] **2. A failed start is permanent.** Fixed in `aaec2fd`. When the models couldn't be downloaded, the search thread ended,
  and nothing was searched or indexed until the app was restarted.

### Wrong results

- [x] **3. Edited photos keep their old thumbnail and shape.** Fixed. Both are kept with the version of the file they're
  from. When something in a source changed, and after each check of it, the photos that have another version by then are
  read again.
- [x] **4. A photo that can't be read once counts as unreadable until it changes.** Fixed. Only files that can be opened
  but aren't photos are remembered as such. Photos that are only in iCloud, that the app may not read, or whose drive goes
  away meanwhile, are tried again, both for the filters and for which way up they are.
- [x] **5. "More like this" breaks after a moved source is located.** Fixed. The current search kept looking for the photos
  where they were, and so it did when Apple Photos had a new file for an edited photo.

### Smaller

- [x] **6. One damaged file keeps the app from opening.** It still does, so as not to save over the file, but a dialog
  now says which file it is, what's wrong with it, and shows it in Finder.
- [x] **7. What's known about removed sources may never be forgotten.** Fixed. A catalog without photos counts as read once
  it has been, and `settings.json` says that something is still to be forgotten until it has been.
- [x] **8. Errors in the status line last too long, or not long enough.** Fixed. What's going on and what went wrong are
  apart (`status.rs`), and both are shown. Each error stays until the same thing works, or its source is removed.
- [x] **9. Deleting a gallery can silently do nothing.** Fixed. It's found by its name, which no other gallery has, so it
  may change while the question is open.
- [x] **10. Comparing compositions ignores the last 2 of 578 values.** Fixed. `order::dot` left out what doesn't fill a
  group of 16.
- [x] **11. Quitting stops an export partway, without asking.** Fixed. It asks first, whether the window is closed or the
  app is quit from its menu, the Dock or by logging out.

## Stronger types

- [x] **A `Status` instead of `index_status: String`.** Done, with 8.
- [x] **`Turns` instead of `u8`** for quarter turns. Done, in `turns.rs`. Any number in `turns.json` is understood, less its
  whole turns.
- [x] **Catalogs that are `Unread` or `Read`**, instead of one that's empty until it's read, with `is_read` to tell. Done:
  one that hasn't been read is a `Source::Unread`, and a `Catalog` always has been.
- [x] **A `GalleryId`** instead of an index (`View::Gallery`, the menus) or its name. Done. It isn't saved. What's searched
  for or exported is `Named` photos, which needn't be a gallery's.
- [x] **Grouped results as an enum.** Done: `Found` is `Plain` photos or `Grouped` ones, each of which has a place.
- [x] **A number type for each kind of request**: searches, collections and copies are all `u64`. Done, in `numbers.rs`,
  also for drops of promised photos.
- [x] **`SourcePath` and `PhotoPath`.** Sources, folders and photos are all `String`, so swapping `from` and `to`, or a
  folder and its source, compiles. Done, in `paths.rs`. Folders inside sources are still text. `from` and `to` are named,
  in a `Move`.

## Abstractions

- [x] **A photo cache** with the shapes and the three sizes of images, instead of the loops over `thumbs`, `large` and
  `full`. Done, in `photo_cache.rs`.
- [x] **An `Indexing` struct** taken out of `Library`: the queue, the process, the moves, and the flags about them.
  `Library` has over 50 fields, and this part has the most complicated states. Done, in `indexing.rs`: it says what to do
  next, `Library` does it, and only one thing at a time can change the index.
- [x] **One worker that runs only the newest request.** `search_thread` and `grouping_thread` have the same loop. Done, in
  `newest.rs`: `Requests` gives a thread the newest one, and tells it when that's outdated.
- [x] **One way to read photos on several threads.** `FactsDb::facts` and `upright::look_at` do the same. Done, in
  `threads.rs`, which reading shapes and photos to search for use too. A photo that makes the reading panic no longer
  takes the others with it.

## Order

Everything here is done.
