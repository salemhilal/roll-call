# Features

What the app does today, as a tree: area, feature, behavior. Why it works the way it does is in [PLAN.md](PLAN.md).

After each line is what checks it:

- `a_test_name`: an automated test, run by `cargo test --profile quick`.
- `a_test_name`\*: a test that only runs when asked, because it needs the models, real photos or another app.
- **by hand**: no automated test. Try it before a release.

A line covers what it says, not everything around it. Change this file in the same commit as the feature.

## Search

- By words
  - Finds the photos that best fit a description, as it's typed: rclip's own tests, in `vendor/rclip`; as it's typed, **by hand**
  - While typing, only the newest search counts: `only_the_newest_request_counts`, `the_threads_answer_the_newest_request`\*
  - Letters that are shortcuts elsewhere only type in the search field: `typing_letters_that_are_shortcuts_only_searches`
  - Command-F goes to the search field and back, also from a gallery: `command_f_goes_to_the_search_field_and_back`, `command_f_comes_back_to_the_search_from_a_gallery`
- By example
  - "More like this" on a gallery finds photos like what its photos have in common: **by hand**
    - Also after its photos are somewhere else: `a_moved_source_keeps_everything_about_its_photos`, `an_edited_photo_of_a_photos_library_stays_in_galleries_and_the_search`
  - Dropped photos do the same, one or several, whether they're in the index or not: `dropped_photos_are_searched_for`, `finds_photos_like_a_file_that_isnt_indexed`\*
    - From Finder, and other apps that drag files: **by hand** for the drag itself
    - From Apple Photos, and other apps that promise files: `promised_photos_are_searched_for_and_kept_until_another_search`, `is_done_once_all_files_are_there`, `nothing_promised_is_an_error`, `finds_the_promises_of_images`\*; **by hand** for the drag itself
    - Anything that isn't a photo is ignored: `dropped_photos_are_searched_for`
    - While they're over it, the window is blurred under blue and says what dropping them does: **by hand**
  - The example shows as a badge in the search field. Words narrow it, and × or Backspace removes it: `a_gallery_search_is_a_badge_that_words_narrow`; ×, and that a long name is cut off, **by hand**
- Which photos are found
  - Only those in checked sources: `searches_only_in_what_is_checked`, `searches_what_is_checked`
  - The best 500, or another number from the menu: `the_menu_sets_how_searches_work`
  - Without blank photos, black or white, if they're hidden: `black_and_white_photos_are_blank_but_not_gray_or_colored_ones`, `white_photos_may_have_dark_edges_but_nothing_inside`, `older_settings_still_hide_black_photos`
  - Without duplicates, if they're hidden: of the same picture, the one with the most pixels stays: `keeps_the_largest_of_the_same_picture_in_the_first_ones_place`
- Order
  - Best match first: rclip's own tests
  - Folders together: `keeps_folders_together_with_the_best_match_first`
  - Similar photos together: `puts_shots_of_the_same_thing_together`, `copies_and_few_photos_are_no_trouble`

## Grouping

- Stacks of photos that are alike, and groups of those stacks
  - Every two photos in one are as alike as the range says: `groups_are_as_alike_as_asked_and_not_more`, `percentages_go_both_ways`
  - Groups come in the order of the results, with what's in none at the end: `groups_come_in_order_with_the_rest_at_the_end`
  - Selects and galleries are grouped too: `galleries_are_grouped_like_results`, `a_grouped_collection_keeps_its_groups_until_its_grouped_again`
  - In a chosen folder, stacks only have its photos: `stacks_only_have_the_photos_in_the_chosen_folder`
- Photos are compared by
  - What the model sees in them: `groups_are_as_alike_as_asked_and_not_more`
  - Their colors: `colors_are_compared_wherever_they_are`
  - Their composition: `compositions_are_compared_by_where_the_subject_is`, `averages_cells_and_keeps_them_in_range`, `all_features_count_however_many`
- The grouping panel
  - Sets up to two layers, by name ("same shot") or by range: `the_panel_sets_the_layers`
  - Shows two photos from each end of the range: `examples_are_from_both_ends_of_the_range`
- Stacks in use
  - S, or the number on a stack, opens and closes it: `stacks_open_and_close`
  - A closed stack counts as all of its photos: `a_closed_stack_is_all_of_its_photos`

## Looking at photos

- The grid
  - Rows of one height, in the photos' own shapes: `fills_rows_and_moves_between_them`, `finds_photos_by_where_they_are`
  - Photos stay in place once their shapes are known: `photos_stay_in_place_when_their_shapes_are_read`, `a_photo_is_measured_once_until_its_tried_again`
  - A photo that's edited in another app is shown as it is now, seconds later: `an_edited_photo_is_read_again`, `photos_are_kept_at_each_size_until_they_change`
  - Pinching or the size control makes them larger and smaller, in place: `pinching_keeps_the_photo_under_the_pointer`, `resizing_photos_keeps_the_top_row_in_place`, `the_size_control_follows_the_pointer_outside_it`
  - Photos move to their new places, unless the Mac is set to reduce motion: `photos_move_to_their_new_places_and_new_ones_appear`; reduced motion, **by hand**
- The viewer
  - Space or a double-click opens and closes it, and Escape or ← closes it: `quick_views_buttons_go_back_and_pick`, `double_clicking_the_top_of_the_viewer_leaves_it_open`; double-clicking a photo, **by hand**
  - Moving in it moves the selection: `moving_in_the_viewer_moves_the_selection`
  - Down goes into a stack, and Up back out: `the_viewer_goes_into_stacks_and_back`
  - With several selected, it stays among those: `keys_extend_the_selection_and_the_viewer_stays_in_it`
- Which way up photos are
  - Command-[ and Command-] turn a photo, only in the app: `turning_a_photo_is_remembered_and_changes_its_shape`, `turns_clockwise`, `facts_turn_with_the_photo`
  - V, or "b&w", shows color photos in black and white until it's closed: `the_viewer_shows_color_photos_in_black_and_white`, `tells_color_from_black_and_white`; how they look, **by hand**
  - Scans are turned upright by themselves, when it's clear: `only_tags_that_mean_something_count`, `others_in_the_folder_tell_which_side_is_up`, `would_turn`\*
  - It learns from the photos turned by hand, and never changes those: `learns_what_it_didnt_know`, `settles_once_and_not_what_someone_turned`
- Formats
  - RAW files show the preview their camera saved: **by hand**
- The line at the bottom has the photo's place, path and score, and what's going on: **by hand**
  - What went wrong stays there until the same thing works: `an_error_is_shown_until_what_failed_works`, `an_error_stays_until_the_same_thing_works`

## Selecting

- Arrows move; Shift with an arrow and Command-A select more: `keys_extend_the_selection_and_the_viewer_stays_in_it`, `a_closed_stack_is_all_of_its_photos`
- Clicks with Shift or Command select several: `clicks_with_shift_and_command_select_several`
- Dragging a rectangle, from beside the photos or with Shift from anywhere, selects what it touches: `dragging_with_shift_selects_what_it_touches`
- The selection stays on its photo, in view, when the results change: `the_selection_stays_on_its_photo_until_another_search`, `another_order_keeps_the_selection_in_view`, `grouping_keeps_the_selection`

## Selects and galleries

- Selects, a quick pile
  - B, or the box on a photo, adds it or takes it out: `toggles_selects_in_the_order_picked`, `clicking_a_circle_picks_the_photo_without_scrolling`, `quick_views_buttons_go_back_and_pick`
  - The viewer closes with the last photo taken out: `taking_the_last_photo_out_of_selects_closes_the_viewer`
- Galleries
  - Selects can be saved as a new one, or moved to one there is: `picks_photos_and_saves_them_as_a_gallery`, `the_menu_makes_a_new_gallery_of_selects`, `adds_selects_to_a_gallery_there_is`, `saving_selects_empties_them_and_adds_to_a_gallery_of_the_same_name`
  - Photos can be taken out of one: **by hand**
  - One can be deleted, after asking, even if it changes meanwhile: `escape_and_deleting_a_gallery_leave_the_keys_working`, `a_gallery_stays_the_same_one_when_another_is_deleted`
- Photos can be dragged to either: `dragging_a_photo_adds_it_to_selects_and_galleries`, `dragging_a_selected_photo_takes_the_others_along`, `adds_a_photo_once_and_moves_selects_into_a_gallery`, `the_drag_label_stays_in_the_window`

## People

- Finds the faces in photos while indexing, the way the photos are turned: `faces_are_kept_until_the_photo_changes`, `areas_turn_with_the_photo`, `aligns_a_turned_and_scaled_face`; finding them, **by hand**
- Tells which faces are the same person's: `faces_that_are_alike_are_one_person`, `tells_people_apart`\*, `groups_people`\*
- "people" in the sidebar shows a face of each: those with names, and below them everyone else who's in two photos or more: `people_without_names_come_below_a_line`, `a_portrait_is_a_square_around_the_face`; how they look, **by hand**
- Clicking a name changes it, there or above someone's photos: `people_get_names_that_others_have_too`, `a_persons_photos_are_shown_and_can_be_someone_elses`
  - It suggests the names there are, of the people who look the most alike first: `suggests_names_that_fit_with_the_most_alike_first`
  - The same name makes different faces one person, after asking if both had names: `the_same_name_makes_different_faces_one_person`, `two_people_with_names_are_only_made_one_after_asking`
  - Tab goes on to the next person without a name: `people_get_names_that_others_have_too`
  - People with different names are never taken for one: `people_with_different_names_stay_apart`
- Clicking a face shows all of the person's photos, which can be grouped and exported: `a_persons_photos_are_shown_and_can_be_someone_elses`; exporting, **by hand**
- "Not …" in a photo's menu takes out someone else's face for good: `a_face_that_isnt_theirs_stays_out`, `a_persons_photos_are_shown_and_can_be_someone_elses`
- Names stay when a source moves: `names_stay_with_photos_that_are_elsewhere_now`

## Taking photos elsewhere

- Copying
  - Command-C copies photos as full-size JPEGs, turned as shown: `copies_photos_from_the_grid_and_the_viewer`
  - Copies left by earlier runs are removed after a day: `removes_only_old_copies`
  - Option-Command-C copies the path: `copies_the_selected_photos_path`
- Exporting Selects or a gallery
  - As the original files, or as JPEGs up to a chosen size: `jpegs_are_alike_in_size_and_turned_as_shown`, `the_export_dialog_remembers_what_was_chosen`
  - JPEGs have no metadata, so no locations: **by hand**
  - Never writes over anything, and tells what couldn't be exported: `copies_into_a_new_folder_and_replaces_nothing`
  - Says when it's done or has failed, and a click shows the folder: `a_finished_export_is_mentioned_for_a_while_and_a_failed_one_stays`; the click, **by hand**
- Dragging photos to other apps: **by hand**
- Command-R shows a photo in Finder: **by hand**

## Sources

- Folders
  - Adding one, with all the folders inside it: **by hand**
  - Ignoring a folder inside one leaves it out: `whats_ignored_is_left_out`, `skips_only_whats_ignored`, `folders_added_inside_ignored_ones_count`, `folders_are_taken_literally_and_sources_arent_ignored`
  - So does ignoring a pattern, such as `*_framed.*`, wherever it fits: `patterns_fit_files_and_folders_anywhere`, `finds_nothing_ignored_on_disk`
  - The settings list what's ignored, in fields to type in: `the_settings_dialog_ignores_folders_and_patterns`, `tidies_what_was_typed`; choosing a folder in an empty one, **by hand**
  - What's known about ignored photos is forgotten after five minutes, except those in Selects and galleries: `an_ignored_folder_is_forgotten_unless_thats_undone_soon`, `forgets_whats_ignored_but_not_whats_kept_or_added_in_it`
- Lightroom Classic catalogs
  - Read from a copy, even while Lightroom is open: `reads_an_open_catalog_without_touching_it`, `refuses_what_is_not_a_catalog`
  - Only the catalog's own photos are found: `a_catalog_shows_only_its_own_photos_under_its_own_folders`
- Apple Photos libraries
  - Read from a copy of the database, with edited photos in their edited version: `finds_the_file_of_each_photo_and_when_it_was_taken`
  - Shown by month, apart from the folders around them: `a_photos_library_shows_its_photos_by_month_and_keeps_them_to_itself`
- When one isn't there
  - Its photos are hidden until its drive is back, and then checked for changes: `a_missing_drive_is_left_out_until_its_back`, `tells_drives_from_folders`
  - A catalog that misses only some of its folders stays usable: `a_catalog_can_miss_some_of_its_folders`
  - "Locate" says where it is now, and keeps everything known about its photos: `a_moved_source_keeps_everything_about_its_photos`, `what_is_kept_moves_with_the_folder`, `paths_move_once`
- Removing one forgets what's known about its photos, except those another source or a gallery has: `a_removed_source_is_gone_for_good`, `forgets_what_no_source_has`
  - Also if the app quits before that's done: `a_removed_source_is_gone_for_good`
- The sidebar
  - Shows the folders that have results, and how many: `shows_added_folders_and_only_the_folders_inside_with_results`
  - Clicking one shows only its results: `a_folder_shows_only_its_results_and_gives_way_when_it_has_none`, `goes_up_from_a_folder_that_lost_its_results`
  - Shows where the selected photos are, and can show only that: `locates_the_folders_of_selected_photos`, `the_sidebar_scrolls_to_the_selected_photos_folder`
  - Opens a folder in Finder: **by hand**

## Indexing

- In a process of its own, at a lower priority, while searches go on: **by hand**
- When it happens
  - When photos change, once they stop changing: `hears_of_a_new_photo`, `waits_until_changes_stop_but_not_forever`, `only_photos_and_folders_matter`, `asks_about_no_folder_inside_another`
  - At launch, and every 6 hours or as set: `the_settings_dialog_sets_the_schedule`, `sources_are_checked_again_after_the_hours_that_are_set`; at launch, **by hand**
  - Not in Low Power Mode, unless it was asked for: `low_power_mode_pauses_indexing_unless_it_was_asked_for`, `low_power_mode_is_mentioned_while_theres_something_to_do`
  - Never while the app itself changes the index, such as for a source that has moved: `the_index_is_changed_by_one_thing_at_a_time`
- Photos that are gone are dropped, if that's sure: `drops_only_photos_that_are_surely_gone`, `keeps_the_photos_of_a_missing_folder`, `a_link_that_leads_nowhere_isnt_gone`
- A photo is only read again when it changes: `reads_a_photo_once_until_it_changes`
  - Or if it couldn't be opened before: `tries_a_photo_again_that_couldnt_be_opened`
  - One that can't be read doesn't hold up the others: `one_that_cant_be_read_doesnt_hold_up_the_others`
- iCloud files that aren't downloaded are skipped, not downloaded: **by hand**
- The models are downloaded the first time, about 1 GB: **by hand**
  - If that fails, the line at the bottom says why, and "try again" or an update tries again: `tries_again_to_open_the_engine_when_asked_to`; the button, **by hand**

## The app itself

- Runs while its window is open, and quits when that's closed: **by hand**
  - Asks first if photos are still being exported: `quitting_during_an_export_is_asked_about`; from the Dock or when logging out, **by hand**
- Remembers settings, sources, collections, names and rotations between runs: `saves_and_loads_and_refuses_a_damaged_file`, `kept_turns_are_numbers_and_any_number_is_understood`, `a_borrowed_photo_finds_the_same_one`
  - Opens with a damaged settings file, and sets that aside: `opens_with_damaged_settings_and_keeps_them`
  - Doesn't open if another of those is damaged, and leaves it as it is. A dialog says which: `says_which_damaged_file_keeps_it_from_opening`; the dialog itself, **by hand**
- Keeps the data from before it was called Roll Call: `data_from_before_the_app_was_renamed_is_kept`
- Improves its older database without losing anything: `rebuilds_the_wasteful_table_without_losing_anything`
- Has its icon in the Dock, and its name in the menu bar, also when it runs without a bundle: **by hand**
- "About Roll Call" says which version it is and what it's made with: **by hand**
- Comes as a signed and notarized app with its licenses, built for each release: the release workflow checks the signature
  and that Apple accepted it; opening the download, **by hand**

## Not yet

- Updating itself
- A global hotkey
- Leaving things out of a search ("beach, but no people")
- Albums from Apple Photos in the sidebar
