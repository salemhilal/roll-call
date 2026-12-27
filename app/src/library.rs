//! What outlives the window: the folders, the collections, the results, and the search thread and indexer process.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::*;
use rclip::db::Db;
use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, is_catalog};
use crate::collections::Collections;
use crate::engine::{self, Engine, Query};
use crate::facts::{Enough, Facts, FactsDb, Picker, Version};
use crate::folders::{self, Source};
use crate::group::{self, Example, Found, LAYERS, Layer, Likeness, Pairs, Place};
use crate::indexer::Message;
use crate::missing;
use crate::missing::Missing;
use crate::native;
use crate::order::{self, Order};
use crate::status::{About, Activity, Status};
use crate::thumbs::{self, Images, Shape};
use crate::turns::Turns;
use crate::watch::Watch;
use crate::{export, store, upkeep};

/// How long to say that an export is done, or that something can't be.
const MENTIONED: Duration = Duration::from_secs(10);
/// What an earlier run left of photos copied to the clipboard may still be pasted for this long.
const COPIES_KEPT: Duration = Duration::from_secs(24 * 3600);
/// How long what's known about an ignored folder is kept, in case that's undone.
const IGNORED_KEPT: Duration = Duration::from_secs(5 * 60);
/// Photos that someone turned teach the scorer once they've turned none for this long.
const LEARNED_AFTER: Duration = Duration::from_secs(60);
const COPIES: &str = "rclip-mac-copied-";
pub const UP_TO_DATE: &str = "index up to date";
/// The most photos a search can be set to find.
const MOST_RESULTS: usize = 20_000;
/// About how many photos a window shows at first. Their shapes are read before showing any results.
const FIRST_SHOWN: usize = 60;
/// Searches that take longer than this show their first results early.
const SOON: Duration = Duration::from_millis(400);
/// Twice the size they're drawn at, for Retina screens.
const THUMB_PIXELS: usize = 480;
const LARGE_PIXELS: usize = 960;
const FULL_PIXELS: usize = 3000;

/// Photos in the grid are drawn this tall, in points.
pub const ROW_HEIGHTS: std::ops::RangeInclusive<f32> = 80.0..=320.0;
/// Up to this height the smaller size is sharp.
const THUMB_HEIGHT: f32 = 160.0;
/// The shape of a photo that hasn't been measured, or can't be.
const USUAL_ASPECT: f32 = 1.5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
  pub row_height: f32,
  /// The added folders and catalogs that searches skip.
  pub unchecked: Vec<String>,
  /// Folders in the added ones that are neither indexed nor searched.
  pub ignored: Vec<String>,
  /// When those were ignored whose photos are still in the index.
  pub ignored_at: BTreeMap<String, SystemTime>,
  /// Sources were removed, and what's known about their photos should be too.
  pub is_forgetting_due: bool,
  /// How many photos a search finds, at most.
  pub results: usize,
  pub order: Order,
  /// How results are grouped, if they are.
  pub layers: Vec<Layer>,
  /// It used to hide only black photos.
  #[serde(alias = "hide_black")]
  pub hide_blank: bool,
  pub hide_duplicates: bool,
  /// The sidebar shows only the folders of the selected photos.
  pub condensed: bool,
  pub export: export::Options,
  /// Check a folder again when its photos change.
  pub watch: bool,
  /// The hours between checks of all folders, or none but the one at the start.
  pub check_hours: Option<u32>,
  /// Index nothing in Low Power Mode, unless asked to.
  pub pause_in_low_power: bool,
}

impl Default for Settings {
  fn default() -> Self {
    Settings {
      row_height: 150.0,
      unchecked: Vec::new(),
      ignored: Vec::new(),
      ignored_at: BTreeMap::new(),
      is_forgetting_due: false,
      results: 500,
      order: Order::default(),
      condensed: false,
      layers: Vec::new(),
      hide_blank: false,
      hide_duplicates: false,
      export: export::Options::default(),
      watch: true,
      check_hours: Some(6),
      pause_in_low_power: true,
    }
  }
}

impl Settings {
  /// Whether searches need to know more about photos than what's in the index.
  fn needs_facts(&self) -> bool {
    let by_facts = self.layers.iter().any(|layer| layer.by != Likeness::Anything);
    self.hide_blank || self.hide_duplicates || by_facts
  }
}

/// Whose photos were forgotten.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Forgotten {
  Removed,
  Ignored,
}

/// A search for the search thread to run.
pub struct Request {
  /// Later searches have higher numbers.
  number: u64,
  query: Query,
  checked: Vec<Source>,
  unchecked: Vec<Source>,
  /// Folders that aren't there. Their photos are in the index, but can't be shown.
  missing: Vec<String>,
  ignored: Vec<String>,
  limit: usize,
  order: Order,
  layers: Vec<Layer>,
  hide_blank: bool,
  hide_duplicates: bool,
  turns: Arc<HashMap<String, Turns>>,
}

/// Selects or a gallery, for the grouping thread to group.
pub struct Collection {
  /// Later ones have higher numbers.
  number: u64,
  photos: Vec<String>,
  layers: Vec<Layer>,
  turns: Arc<HashMap<String, Turns>>,
}

/// What's known about photos, for grouping them.
struct Known<'a> {
  db: &'a Db,
  facts: &'a mut FactsDb,
  /// How far they're turned.
  turns: &'a HashMap<String, Turns>,
  /// What they were found in, which tells where they're shown.
  sources: &'a [Source],
}

/// Selects or a gallery, grouped like results. Its first photos count as the best matches.
#[derive(Default)]
struct Grouped {
  number: u64,
  photos: Vec<String>,
  layers: Vec<Layer>,
  /// What's known so far. It has the same photos, but may be grouped as before.
  found: Found,
  /// How that is grouped.
  found_layers: Vec<Layer>,
}

impl Grouped {
  /// Photos that are gone leave their places, and new ones are by themselves until all are grouped again.
  fn change(&mut self, photos: &[String]) {
    let there: HashSet<&String> = photos.iter().collect();
    let old = std::mem::take(&mut self.found);
    let is_grouped = old.places.len() == old.photos.len();
    let (mut kept, mut places) = (Vec::new(), Vec::new());
    for (photo, place) in old.photos.into_iter().zip(old.places).filter(|_| is_grouped) {
      if there.contains(&photo) {
        kept.push(photo);
        places.push(place);
      }
    }
    let known: HashSet<String> = kept.iter().cloned().collect();
    let next = places.iter().map(|place| place.stack + 1).max().unwrap_or(0);
    let new = photos.iter().filter(|photo| !known.contains(*photo));
    for (stack, photo) in (next..).zip(new) {
      kept.push(photo.clone());
      places.push(Place { stack, group: None });
    }
    self.photos = photos.to_vec();
    self.found = Found {
      photos: kept,
      places,
      examples: Vec::new(),
    };
  }
}

/// How an export is going, or went.
#[derive(Clone, Default, PartialEq)]
pub struct ExportStatus {
  pub text: String,
  /// Everything was copied.
  pub is_done: bool,
  /// Where to, once it's over.
  pub folder: Option<String>,
}

/// Photos made ready for the clipboard.
pub struct Copied {
  /// Later ones have higher numbers.
  number: u64,
  /// The clipboard's count when they were asked for.
  clipboard: isize,
  /// Has the files, until this is dropped.
  _folder: tempfile::TempDir,
  files: Vec<PathBuf>,
  /// What's in the file, if there's only one.
  picture: Option<Vec<u8>>,
  failed: Vec<String>,
}

/// Whether the index and the models are there, which searching and indexing take.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineState {
  /// The models have to be downloaded first if they're missing.
  Opening {
    is_downloading: bool,
  },
  Ready,
  /// Why. It's tried again when someone asks for that.
  Failed(String),
}

impl EngineState {
  fn opening(datadir: &Path) -> Self {
    EngineState::Opening {
      is_downloading: !engine::has_models(datadir),
    }
  }
}

/// What the search thread and the indexer process report.
pub enum Update {
  Ready,
  Failed(anyhow::Error),
  /// For the search with this number.
  Results(u64, Result<Found, String>),
  /// For the collection with this number.
  Grouped(u64, Result<Found, String>),
  Catalog(String, anyhow::Result<Arc<Catalog>>),
  /// How well the photos that this search may show match it.
  Scores(u64, HashMap<String, f32>),
  /// For photos measured since the last ones.
  Shapes(Vec<(String, Shape)>),
  /// These photos changed after they were read for the window. Their shapes now follow, for those that can be read.
  Edited(HashSet<String>, Vec<(String, Shape)>),
  Exporting(ExportStatus),
  /// An export is over, whether it worked or not.
  Exported(ExportStatus),
  Copied(Copied),
  /// The photos that turned out to be on their side or upside down, and how far to turn them.
  Upright(HashMap<String, Turns>),
  /// Photos in this folder or catalog did.
  Changed(String),
  Watching(Result<(), String>),
  /// What's missing of the sources now, by their paths.
  Missing(HashMap<String, Missing>),
  /// What was kept about the first folder or catalog is now about the second.
  Moved(String, String, anyhow::Result<()>),
  /// What was known about removed sources or ignored folders isn't anymore.
  Forgotten(Forgotten, anyhow::Result<()>),
  /// Low Power Mode was turned on or off.
  Power,
  Index(Message),
  /// The indexer process ended.
  IndexerExited,
}

/// The state that outlives the window.
pub struct Library {
  /// The paths of the folders and Lightroom catalogs added.
  pub folders: Vec<String>,
  /// The same. A catalog is empty until it has been read.
  pub sources: Vec<Source>,
  queue: VecDeque<String>,
  indexing: Option<(String, Child)>,
  /// Folders and catalogs that are somewhere else now, and where.
  moves: VecDeque<(String, String)>,
  /// What's known about the photos of removed sources should be forgotten. The settings say so until it's done.
  is_forgetting_due: bool,
  /// The same for ignored folders, other than those ignored just now.
  is_purge_due: bool,
  /// The indexer mustn't run meanwhile.
  is_changing_index: bool,
  is_low_power: bool,
  /// Someone asked for what's in the queue, so nothing pauses it.
  is_asked_for: bool,
  missing: HashMap<String, Missing>,
  watcher: Option<Watch>,
  /// When all folders were last checked, or began to be.
  pub checked: Option<SystemTime>,
  status: Status,
  engine: EngineState,
  /// To the search thread, to open the engine again after that failed.
  retries: Option<mpsc::Sender<()>>,
  datadir: PathBuf,
  pub query: Query,
  search_number: u64,
  pub results: Vec<String>,
  /// The search that found them.
  pub results_query: Query,
  /// The order they're in.
  pub results_order: Order,
  /// How they're grouped.
  results_layers: Vec<Layer>,
  /// See `Found`.
  places: Vec<Place>,
  examples: Vec<Option<Pairs>>,
  pub collections: Collections,
  collections_file: PathBuf,
  folders_file: PathBuf,
  settings: Settings,
  settings_file: PathBuf,
  /// Also about copying.
  pub export_status: Option<ExportStatus>,
  /// How many exports are going on.
  exports: usize,
  /// Someone wants to quit whatever is going on.
  is_quitting: bool,
  copies: u64,
  /// What was copied last, and before that, which an app may still be reading.
  copied: VecDeque<Copied>,
  /// Files another app wrote for the current search, for photos dropped here.
  dropped: Option<tempfile::TempDir>,
  scores: HashMap<String, f32>,
  shapes: HashMap<String, Shape>,
  /// How far photos are turned. The files stay as they are.
  turns: HashMap<String, Turns>,
  turns_file: PathBuf,
  /// The same for photos that nobody turned, but that the indexer found to need it.
  found_turns: HashMap<String, Turns>,
  /// How often photos were turned, to tell when that's over.
  turned: u64,
  /// Photos being measured, or that can't be.
  measuring: HashSet<String>,
  /// Photos at the grid's two sizes, and at the window's.
  pub thumbs: Images,
  pub large: Images,
  pub full: Images,
  searches: mpsc::Sender<Request>,
  /// The collection last shown while there were layers.
  grouped: Grouped,
  collection_number: u64,
  /// To the thread that groups those.
  groups: Option<mpsc::Sender<Collection>>,
  pub updates: UnboundedSender<Update>,
}

/// Opens something. If that fails, it says so and tries again each time that's asked for. Nothing if the app is gone.
fn keep_opening<T>(
  open: impl Fn() -> anyhow::Result<T>,
  retries: &mpsc::Receiver<()>,
  updates: &UnboundedSender<Update>,
) -> Option<T> {
  loop {
    match open() {
      Ok(opened) => return Some(opened),
      Err(error) => updates.unbounded_send(Update::Failed(error)).ok()?,
    }
    retries.recv().ok()?;
  }
}

/// Keeps the models loaded, and runs the newest search asked for.
fn search_thread(searches: mpsc::Receiver<Request>, retries: mpsc::Receiver<()>, updates: UnboundedSender<Update>) {
  let open = || {
    let engine = Engine::open()?;
    engine.model.load_text()?;
    Ok((engine, FactsDb::open(&engine::facts_file()?)?))
  };
  let Some((engine, mut facts)) = keep_opening(open, &retries, &updates) else {
    return;
  };
  let _ = updates.unbounded_send(Update::Ready);
  let mut measured = HashSet::new();
  let mut newer = None;
  while let Some(mut request) = newer.take().or_else(|| searches.recv().ok()) {
    while let Ok(newer) = searches.try_recv() {
      request = newer;
    }
    match search(&engine, &mut facts, &request, &searches, &updates, &mut measured) {
      Ok(interrupted) => newer = interrupted,
      Err(error) => {
        let _ = updates.unbounded_send(Update::Results(request.number, Err(format!("{error:#}"))));
      }
    }
  }
}

/// Groups the newest collection asked for. It's a thread of its own, so as not to hold up searches or wait for them.
fn grouping_thread(collections: mpsc::Receiver<Collection>, updates: UnboundedSender<Update>) {
  let mut opened = None;
  let mut newer = None;
  while let Some(mut collection) = newer.take().or_else(|| collections.recv().ok()) {
    while let Ok(newer) = collections.try_recv() {
      collection = newer;
    }
    let number = collection.number;
    let grouped = (|| {
      let (db, facts) = match &mut opened {
        Some(opened) => opened,
        None => opened.insert((engine::open_index()?, FactsDb::open(&engine::facts_file()?)?)),
      };
      let Collection {
        photos, layers, turns, ..
      } = collection;
      let mut known = Known {
        sources: &[],
        db,
        facts,
        turns: &turns,
      };
      arrange(&mut known, photos, Order::Match, &layers, &collections, &mut |_| {})
    })();
    let grouped = match grouped {
      Ok(Ok(found)) => Ok(found),
      Ok(Err(interrupted)) => {
        newer = Some(interrupted);
        continue;
      }
      Err(error) => Err(format!("{error:#}")),
    };
    let _ = updates.unbounded_send(Update::Grouped(number, grouped));
  }
}

/// Runs a search and reports the results: first those a window shows, then all of them. Returns a newer search if one
/// was asked for in the meantime, and leaves this one unfinished.
fn search(
  engine: &Engine,
  facts: &mut FactsDb,
  request: &Request,
  searches: &mpsc::Receiver<Request>,
  updates: &UnboundedSender<Update>,
  measured: &mut HashSet<String>,
) -> anyhow::Result<Option<Request>> {
  let start = Instant::now();
  let turned = |photo: &str| request.turns.get(photo).copied().unwrap_or_default();
  let filtering = request.hide_blank || request.hide_duplicates;
  // More, to have enough left once some are hidden.
  let ranked = if filtering { request.limit * 3 } else { request.limit };
  let is_missing = |photo: &str| request.missing.iter().any(|folder| folders::contains(folder, photo));
  let sources = [&request.checked[..], &request.unchecked[..]].concat();
  let wanted = |photo: &str| {
    folders::is_wanted(photo, &request.checked, &request.unchecked)
      && !is_missing(photo)
      && !folders::is_ignored(photo, &request.ignored, &sources)
  };
  let scores = engine.search(&request.query, &wanted, ranked)?;
  let mut ranked: Vec<String> = scores.iter().map(|(photo, _)| photo.clone()).collect();
  updates.unbounded_send(Update::Scores(request.number, scores.into_iter().collect()))?;
  let report =
    |found: Found| -> anyhow::Result<()> { Ok(updates.unbounded_send(Update::Results(request.number, Ok(found)))?) };
  // If grouping takes long, they're shown by how well they match in the meantime, with the shapes of the first ones
  // known. If the app is gone, the search ends soon anyway.
  let mut early = |photos: &[String]| {
    let shapes = thumbs::shapes(&photos[..photos.len().min(FIRST_SHOWN)]);
    let _ = updates.unbounded_send(Update::Shapes(shapes));
    let _ = report(photos.to_vec().into());
  };
  let (order, layers) = (request.order, &request.layers);
  // Which photos are found is up to how well they match, whatever order they're in then.
  let mut found = Found::default();
  if !filtering {
    found = match arrange(
      &mut Known {
        db: &engine.db,
        facts,
        turns: &request.turns,
        sources: &sources,
      },
      ranked,
      order,
      layers,
      searches,
      &mut early,
    )? {
      Ok(found) => found,
      Err(newer) => return Ok(Some(newer)),
    };
    ranked = found.photos.clone();
  }
  let mut picker = Picker::new(request.hide_blank, request.hide_duplicates);
  // In another order, the first ones aren't known before all are.
  let mut shown = request.order != Order::Match || !request.layers.is_empty();
  for (index, photos) in ranked.chunks(FIRST_SHOWN).enumerate() {
    if index > 0
      && let Ok(newer) = searches.try_recv()
    {
      return Ok(Some(newer));
    }
    // The shapes come first, so that what's on screen doesn't shift once it's there.
    if filtering {
      let versions: Vec<_> = photos.iter().map(|photo| Version::at(photo)).collect();
      // The indexer sees to what an earlier version didn't keep: reading that much now would take long.
      let facts = facts.facts(photos, 8, Enough::Look)?;
      let known = photos.iter().zip(&facts).zip(versions);
      let known = known.filter_map(|((photo, facts), version)| {
        let facts = facts.as_ref()?;
        let shape = Shape {
          width: facts.width,
          height: facts.height,
          version: version?,
        };
        Some((photo.clone(), shape))
      });
      let known: Vec<_> = known.collect();
      measured.extend(known.iter().map(|(photo, _)| photo.clone()));
      updates.unbounded_send(Update::Shapes(known))?;
      for (photo, facts) in photos.iter().zip(facts) {
        picker.add(photo.clone(), facts.map(|facts| facts.turned(turned(photo))).as_ref());
      }
      if picker.photos.len() >= request.limit {
        break;
      }
      // Not if the rest will be there in no time: a short list would only flash by.
      if !shown && picker.photos.len() >= FIRST_SHOWN && start.elapsed() > SOON {
        shown = true;
        report(picker.photos.clone().into())?;
      }
    } else {
      let new = photos.iter().filter(|photo| !measured.contains(*photo));
      let new = thumbs::shapes(&new.cloned().collect::<Vec<_>>());
      // Those that can't be read are tried again next time.
      measured.extend(new.iter().map(|(photo, _)| photo.clone()));
      updates.unbounded_send(Update::Shapes(new))?;
      if index == 0 {
        report(std::mem::take(&mut found))?;
      }
    }
  }
  if filtering || ranked.is_empty() {
    picker.photos.truncate(request.limit);
    match arrange(
      &mut Known {
        db: &engine.db,
        facts,
        turns: &request.turns,
        sources: &sources,
      },
      picker.photos,
      order,
      layers,
      searches,
      &mut early,
    )? {
      Ok(found) => report(found)?,
      Err(newer) => return Ok(Some(newer)),
    }
  }
  Ok(None)
}

/// Groups the photos, best match first, and puts them in the order asked for. If that takes long, `early` gets them as
/// they are, once. Returns a newer request if there was one in the meantime.
fn arrange<T>(
  known: &mut Known,
  photos: Vec<String>,
  order: Order,
  layers: &[Layer],
  requests: &mpsc::Receiver<T>,
  early: &mut dyn FnMut(&[String]),
) -> anyhow::Result<Result<Found, T>> {
  let start = Instant::now();
  let mut shown = photos.is_empty();
  if order == Order::Similar && photos.len() > order::MANY {
    shown = true;
    early(&photos);
  }
  let Some(first) = layers.first() else {
    return Ok(put_in_order(known, photos, order, requests)?.map(Found::from));
  };

  let mut newer = None;
  let mut stop = || {
    if !shown && start.elapsed() > SOON {
      shown = true;
      early(&photos);
    }
    newer = requests.try_recv().ok();
    newer.is_some()
  };
  let grouped = (|| -> anyhow::Result<Option<_>> {
    let Some(features) = features(known, &photos, first.by, &mut stop)? else {
      return Ok(None);
    };
    let Some(stacks) = group::group(&features, *first, &mut stop) else {
      return Ok(None);
    };
    let named = |photos: &[String], examples: Option<[Example; 2]>| {
      examples.map(|ends| ends.map(|(percent, a, b)| (percent, photos[a].clone(), photos[b].clone())))
    };
    let mut examples = vec![named(&photos, group::examples(&features, *first))];
    // Of each stack, the best match counts.
    let tops: Vec<String> = stacks.iter().map(|stack| photos[stack[0]].clone()).collect();
    let mut groups = Vec::new();
    if let Some(second) = layers.get(1) {
      let Some(features) = self::features(known, &tops, second.by, &mut stop)? else {
        return Ok(None);
      };
      let Some(found) = group::group(&features, *second, &mut stop) else {
        return Ok(None);
      };
      groups = found;
      examples.push(named(&tops, group::examples(&features, *second)));
    }
    Ok(Some((stacks, tops, groups, examples)))
  })()?;
  let Some((stacks, tops, groups, examples)) = grouped else {
    return Ok(match newer {
      Some(newer) => Err(newer),
      None => Ok(photos.into()),
    });
  };
  let ordered = match put_in_order(known, tops.clone(), order, requests)? {
    Ok(ordered) => ordered,
    Err(newer) => return Ok(Err(newer)),
  };
  let index: HashMap<&String, usize> = tops.iter().zip(0..).collect();
  let order: Vec<usize> = ordered.iter().map(|photo| index[photo]).collect();
  let (order, places) = group::arrange(&stacks, &groups, &order);
  Ok(Ok(Found {
    photos: order.into_iter().map(|index| photos[index].clone()).collect(),
    places,
    examples,
  }))
}

/// What the photos are compared by, or nothing once `stop` says so.
fn features(
  known: &mut Known,
  photos: &[String],
  by: Likeness,
  stop: &mut dyn FnMut() -> bool,
) -> anyhow::Result<Option<group::Features>> {
  if by == Likeness::Anything {
    return Ok(Some(
      engine::features(known.db, photos)?.into_iter().map(Some).collect(),
    ));
  }
  let enough = match by {
    Likeness::Colors => Enough::Colors,
    _ => Enough::Everything,
  };
  let mut features = Vec::new();
  for some in photos.chunks(FIRST_SHOWN) {
    if stop() {
      return Ok(None);
    }
    let facts = known.facts.facts(some, 8, enough)?;
    features.extend(some.iter().zip(facts).map(|(photo, facts)| match by {
      Likeness::Colors => facts.as_ref().map(Facts::colors),
      _ => {
        let turns = known.turns.get(photo).copied().unwrap_or_default();
        facts.and_then(|facts| facts.turned(turns).composition())
      }
    }));
  }
  Ok(Some(features))
}

/// The photos, best match first, in another order, or a newer request if there was one in the meantime.
fn put_in_order<T>(
  known: &Known,
  photos: Vec<String>,
  order: Order,
  requests: &mpsc::Receiver<T>,
) -> anyhow::Result<Result<Vec<String>, T>> {
  Ok(match order {
    Order::Match => Ok(photos),
    Order::Folder => {
      let shown = |photo: &str| {
        let source = known.sources.iter().find(|source| source.contains(photo));
        source.map_or(photo, |source| source.shown(photo)).to_string()
      };
      Ok(order::by_folder(photos, shown))
    }
    Order::Similar => {
      let mut newer = None;
      let stop = || {
        newer = requests.try_recv().ok();
        newer.is_some()
      };
      let order = order::by_likeness(engine::features(known.db, &photos)?, stop);
      match (order, newer) {
        (Some(order), _) => Ok(order.into_iter().map(|index| photos[index].clone()).collect()),
        (None, Some(newer)) => Err(newer),
        (None, None) => Ok(photos),
      }
    }
  })
}

/// Reports which photos the indexer has found to be on their side or upside down.
fn report_turns(updates: &UnboundedSender<Update>) {
  let turns = engine::facts_file().and_then(|file| FactsDb::open(&file)?.turns());
  match turns {
    Ok(turns) => drop(updates.unbounded_send(Update::Upright(turns))),
    Err(error) => eprintln!("cannot tell which photos to turn: {error:#}"),
  }
}

/// Removes the photos that earlier runs copied to the clipboard and couldn't clean up, because the app was quit.
fn remove_copies(folder: &Path, now: SystemTime) {
  for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
    let is_old = || -> std::io::Result<bool> {
      let made = entry.metadata()?.modified()?;
      Ok(now.duration_since(made).is_ok_and(|age| age > COPIES_KEPT))
    };
    if entry.file_name().to_string_lossy().starts_with(COPIES) && is_old().unwrap_or(false) {
      let _ = std::fs::remove_dir_all(entry.path());
    }
  }
}

/// What went wrong with a process, if anything did.
fn succeeded(ended: std::io::Result<std::process::ExitStatus>) -> anyhow::Result<()> {
  let ended = ended?;
  anyhow::ensure!(ended.success(), "it ended early, with {ended}");
  Ok(())
}

fn source(path: &str) -> Source {
  if is_catalog(path) {
    Source::Catalog(Catalog::unread(path).into())
  } else {
    Source::Folder(path.to_string())
  }
}

impl Library {
  /// Reads the saved state and starts the search thread.
  pub fn open(cx: &mut App) -> anyhow::Result<Entity<Self>> {
    let (updates, received) = unbounded();
    let (searches, searches_rx) = mpsc::channel();
    let _ = std::fs::remove_dir_all(engine::scratch()?);
    std::thread::spawn(|| remove_copies(&std::env::temp_dir(), SystemTime::now()));
    let mut library = Self::load(&engine::datadir()?, searches, updates.clone())?;
    library.is_low_power = native::is_low_power();
    let power = updates.clone();
    native::on_low_power_change(move || {
      let _ = power.unbounded_send(Update::Power);
    });
    let (groups, collections) = mpsc::channel();
    library.groups = Some(groups);
    let grouped = updates.clone();
    std::thread::spawn(move || grouping_thread(collections, grouped));
    library.watcher = Some(Watch::start(engine::datadir()?, updates.clone()));
    library.watch();
    let found = updates.clone();
    std::thread::spawn(move || report_turns(&found));
    let (retries, retries_rx) = mpsc::channel();
    library.retries = Some(retries);
    std::thread::spawn(move || search_thread(searches_rx, retries_rx, updates));
    Ok(cx.new(|cx| {
      Self::listen(received, cx);
      Self::check_regularly(cx);
      library
    }))
  }

  /// The saved folders and collections, without starting anything.
  pub fn load(
    datadir: &Path,
    searches: mpsc::Sender<Request>,
    updates: UnboundedSender<Update>,
  ) -> anyhow::Result<Self> {
    let folders_file = datadir.join("folders.json");
    let settings_file = datadir.join("settings.json");
    let collections_file = datadir.join("collections.json");
    // Not worth refusing to open for.
    let mut settings: Settings = store::load(&settings_file).unwrap_or_else(|error| {
      eprintln!("using the default settings: {error:#}");
      let _ = std::fs::rename(&settings_file, settings_file.with_extension("damaged"));
      Settings::default()
    });
    settings.results = settings.results.clamp(1, MOST_RESULTS);
    settings.layers.truncate(LAYERS);
    settings.layers.iter_mut().for_each(|layer| *layer = layer.checked());
    settings.row_height = settings.row_height.clamp(*ROW_HEIGHTS.start(), *ROW_HEIGHTS.end());
    let folders: Vec<String> = store::load(&folders_file)?;
    let turns_file = datadir.join("turns.json");
    Ok(Library {
      sources: folders.iter().map(|path| source(path)).collect(),
      folders,
      turns: store::load(&turns_file)?,
      turns_file,
      found_turns: HashMap::new(),
      turned: 0,
      queue: VecDeque::new(),
      indexing: None,
      moves: VecDeque::new(),
      // An earlier run may have ended before these.
      is_forgetting_due: settings.is_forgetting_due,
      is_purge_due: !settings.ignored.is_empty(),
      is_changing_index: false,
      is_low_power: false,
      is_asked_for: false,
      missing: HashMap::new(),
      watcher: None,
      checked: None,
      status: Status::default(),
      engine: EngineState::opening(datadir),
      retries: None,
      datadir: datadir.to_path_buf(),
      query: Query::default(),
      search_number: 0,
      results: Vec::new(),
      results_query: Query::default(),
      results_order: settings.order,
      results_layers: settings.layers.clone(),
      places: Vec::new(),
      examples: Vec::new(),
      collections: store::load(&collections_file)?,
      collections_file,
      folders_file,
      settings,
      settings_file,
      export_status: None,
      exports: 0,
      is_quitting: false,
      copies: 0,
      copied: VecDeque::new(),
      dropped: None,
      scores: HashMap::new(),
      shapes: HashMap::new(),
      measuring: HashSet::new(),
      // At up to about 0.6 and 2.5 MB each, and the window keeps a copy of those it has drawn.
      thumbs: Images::new(THUMB_PIXELS, 300),
      large: Images::new(LARGE_PIXELS, 80),
      // The photo on screen, its neighbors, and one more, at up to about 25 MB each.
      full: Images::new(FULL_PIXELS, 4),
      searches,
      grouped: Grouped::default(),
      collection_number: 0,
      groups: None,
      updates,
    })
  }

  fn listen(mut received: UnboundedReceiver<Update>, cx: &mut Context<Self>) {
    cx.spawn(async move |this, cx| {
      while let Some(update) = received.next().await {
        if this.update(cx, |this, cx| this.apply(update, cx)).is_err() {
          break;
        }
      }
    })
    .detach();
  }

  /// Changes the collections and saves them.
  pub fn edit_collections<R>(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Collections) -> R) -> R {
    let result = edit(&mut self.collections);
    let saved = store::save(&self.collections, &self.collections_file);
    self.status.note(About::SavingGalleries, saved);
    cx.notify();
    result
  }

  pub fn settings(&self) -> &Settings {
    &self.settings
  }

  pub fn save_settings(&mut self) {
    let saved = store::save(&self.settings, &self.settings_file);
    self.status.note(About::SavingSettings, saved);
  }

  /// Says for a while why something that was asked for can't be done.
  pub fn refuse(&mut self, why: String, cx: &mut Context<Self>) {
    self.status.fail(About::Asked, &why);
    cx.spawn(async move |this, cx| {
      cx.background_executor().timer(MENTIONED).await;
      let _ = this.update(cx, |this, cx| {
        if this.status.problem(&About::Asked) == Some(&why) {
          this.status.settle(&About::Asked);
          cx.notify();
        }
      });
    })
    .detach();
    cx.notify();
  }

  /// Without saving it: the slider passes through many heights.
  pub fn set_row_height(&mut self, height: f32, cx: &mut Context<Self>) {
    self.settings.row_height = height.clamp(*ROW_HEIGHTS.start(), *ROW_HEIGHTS.end());
    cx.notify();
  }

  pub fn is_checked(&self, folder: &str) -> bool {
    !self.settings.unchecked.iter().any(|other| other == folder)
  }

  /// Sets whether searches look in an added folder, and searches again.
  pub fn set_checked(&mut self, folder: &str, checked: bool, cx: &mut Context<Self>) {
    self.settings.unchecked.retain(|other| other != folder);
    if !checked {
      self.settings.unchecked.push(folder.to_string());
    }
    self.save_settings();
    self.search(self.query.clone(), cx);
  }

  /// Changes how searches work, and searches again.
  pub fn change_search(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Settings)) {
    let had_facts = self.settings.needs_facts();
    change(&mut self.settings);
    self.save_settings();
    if !had_facts && self.settings.needs_facts() {
      // The indexer hasn't been working out what that takes.
      self.reindex();
    }
    self.search(self.query.clone(), cx);
  }

  /// Where each of the results is, if they're grouped.
  pub fn places(&self) -> Option<&[Place]> {
    (!self.places.is_empty() && self.places.len() == self.results.len()).then_some(&self.places)
  }

  /// Has Selects or a gallery grouped the way results are, unless it is already.
  pub fn group(&mut self, photos: &[String]) {
    let layers = &self.settings.layers;
    let is_same = self.grouped.photos == photos;
    if is_same && self.grouped.layers == *layers {
      return;
    }
    if layers.is_empty() {
      self.grouped = Grouped::default();
      return;
    }
    if !is_same {
      self.grouped.change(photos);
    }
    self.collection_number += 1;
    self.grouped.number = self.collection_number;
    self.grouped.layers = layers.clone();
    let collection = Collection {
      number: self.collection_number,
      photos: photos.to_vec(),
      layers: layers.clone(),
      turns: self.all_turns(),
    };
    if let Some(groups) = &self.groups {
      let _ = groups.send(collection);
    }
  }

  /// These photos, Selects or a gallery, in the order of their groups, and the place of each. Nothing if they aren't
  /// grouped.
  pub fn grouped(&self, photos: &[String]) -> Option<(&[String], &[Place])> {
    let grouped = &self.grouped;
    let is_this = !photos.is_empty() && !self.settings.layers.is_empty() && grouped.photos == photos;
    (is_this && grouped.found.places.len() == photos.len()).then_some((&grouped.found.photos, &grouped.found.places))
  }

  /// How the results are grouped now, or the collection last grouped.
  pub fn layers(&self, of_results: bool) -> &[Layer] {
    if of_results {
      &self.results_layers
    } else {
      &self.grouped.found_layers
    }
  }

  /// Two photos at each end of each layer's range, of the results or of the collection last grouped.
  pub fn examples(&self, of_results: bool) -> &[Option<Pairs>] {
    if of_results {
      &self.examples
    } else {
      &self.grouped.found.examples
    }
  }

  /// How many stacks and groups have more than one photo, or stack, in the results or in the collection last grouped.
  /// Nothing until they're grouped.
  pub fn count_groups(&self, of_results: bool) -> Option<(usize, usize)> {
    let places = if of_results {
      self.places()?
    } else {
      let found = &self.grouped.found;
      (!found.examples.is_empty()).then_some(&found.places)?
    };
    let stacks = places.chunk_by(|a, b| a.stack == b.stack);
    let groups: HashSet<u32> = places.iter().filter_map(|place| place.group).collect();
    Some((stacks.filter(|stack| stack.len() > 1).count(), groups.len()))
  }

  #[cfg(test)]
  pub fn set_found(&mut self, found: Found) {
    (self.results, self.places) = (found.photos, found.places);
  }

  #[cfg(test)]
  pub fn set_grouped(&mut self, found: Found, cx: &mut Context<Self>) {
    self.apply(Update::Grouped(self.grouped.number, Ok(found)), cx);
  }

  /// Changes a layer and searches again, without saving it: dragging passes through many ranges.
  pub fn try_layer(&mut self, index: usize, layer: Layer, cx: &mut Context<Self>) {
    if let Some(old) = self.settings.layers.get_mut(index)
      && *old != layer
    {
      *old = layer;
      self.search(self.query.clone(), cx);
    }
  }

  pub fn set_export(&mut self, options: export::Options, cx: &mut Context<Self>) {
    self.settings.export = options;
    self.save_settings();
    cx.notify();
  }

  /// How far the photo is turned.
  pub fn turns(&self, photo: &str) -> Turns {
    let turns = self.turns.get(photo).or_else(|| self.found_turns.get(photo));
    turns.copied().unwrap_or_default()
  }

  /// The same for all photos that are turned.
  fn all_turns(&self) -> Arc<HashMap<String, Turns>> {
    let mut turns = self.found_turns.clone();
    turns.extend(self.turns.iter().map(|(photo, turns)| (photo.clone(), *turns)));
    turns.into()
  }

  /// Shows photos the way the indexer found to be upright, other than those that someone turned.
  fn set_found_turns(&mut self, turns: HashMap<String, Turns>, cx: &mut Context<Self>) {
    if turns == self.found_turns {
      return;
    }
    let old = std::mem::replace(&mut self.found_turns, turns);
    let photos: HashSet<&String> = old.keys().chain(self.found_turns.keys()).collect();
    for photo in photos.into_iter().filter(|photo| !self.turns.contains_key(*photo)) {
      let turns = |all: &HashMap<String, Turns>| all.get(photo).copied().unwrap_or_default();
      let further = turns(&self.found_turns) - turns(&old);
      if further != Turns::Zero {
        for images in [&mut self.thumbs, &mut self.large, &mut self.full] {
          if let Some(image) = images.turn(photo, further) {
            cx.drop_image(image, None);
          }
        }
      }
    }
    // Shapes and compositions are different now.
    self.grouped.layers.clear();
    self.search(self.query.clone(), cx);
  }

  /// Has the indexer learn from the photos that were turned, once that's over.
  fn learn_soon(&mut self, photos: &[String], cx: &mut Context<Self>) {
    self.turned += 1;
    let turned = self.turned;
    let sources = self
      .sources
      .iter()
      .filter(|source| photos.iter().any(|photo| source.contains(photo)));
    let sources: Vec<String> = sources.map(|source| source.path().to_string()).collect();
    cx.spawn(async move |this, cx| {
      cx.background_executor().timer(LEARNED_AFTER).await;
      let _ = this.update(cx, |this, cx| {
        // The last one is enough: the indexer reads all turns, whichever source it's on.
        if this.turned == turned
          && let Some(source) = sources.into_iter().find(|source| !this.is_missing(source))
        {
          this.recheck(source);
          cx.notify();
        }
      });
    })
    .detach();
  }

  /// Shows the photos turned further. Returns the images that are no longer drawn.
  pub fn turn(&mut self, photos: &[String], turns: Turns, cx: &mut Context<Self>) -> Vec<Arc<RenderImage>> {
    let mut old = Vec::new();
    for photo in photos {
      match self.turns(photo) + turns {
        // Unless that's to say that what was found is wrong.
        Turns::Zero if !self.found_turns.contains_key(photo) => self.turns.remove(photo),
        turns => self.turns.insert(photo.to_string(), turns),
      };
      let sizes = [&mut self.thumbs, &mut self.large, &mut self.full];
      old.extend(sizes.into_iter().filter_map(|images| images.turn(photo, turns)));
    }
    let saved = store::save(&self.turns, &self.turns_file);
    self.status.note(About::SavingRotation, saved);
    self.learn_soon(photos, cx);
    cx.notify();
    old
  }

  /// The photo at the size the window draws it, once it has been read.
  pub fn full_image(&mut self, photo: &str, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
    self.full.get(photo, self.turns(photo), |library| &mut library.full, cx)
  }

  /// The photo at the size the grid draws it, once it has been read.
  pub fn tile_image(&mut self, photo: &str, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
    let turns = self.turns(photo);
    if self.settings.row_height <= THUMB_HEIGHT {
      return self
        .thumbs
        .get(photo, self.turns(photo), |library| &mut library.thumbs, cx);
    }
    self
      .large
      .get(photo, turns, |library| &mut library.large, cx)
      .or_else(|| self.thumbs.peek(photo))
  }

  /// The photo at the grid's smaller size, whatever size that draws it.
  pub fn small_image(&mut self, photo: &str, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
    self
      .thumbs
      .get(photo, self.turns(photo), |library| &mut library.thumbs, cx)
  }

  pub fn begin_frame(&mut self) {
    for images in [&mut self.thumbs, &mut self.large, &mut self.full] {
      images.begin_frame();
    }
  }

  /// Width and height as shown, once they've been read.
  pub fn size(&self, photo: &str) -> Option<(u32, u32)> {
    let Shape { width, height, .. } = *self.shapes.get(photo)?;
    Some(if self.turns(photo).is_sideways() {
      (height, width)
    } else {
      (width, height)
    })
  }

  /// Width over height.
  pub fn aspect(&self, photo: &str) -> f32 {
    match self.size(photo) {
      Some((width, height)) => width as f32 / height as f32,
      None if self.turns(photo).is_sideways() => 1.0 / USUAL_ASPECT,
      None => USUAL_ASPECT,
    }
  }

  /// How well a result matches the search, up to 1.
  pub fn score(&self, photo: &str) -> Option<f32> {
    self.scores.get(photo).copied()
  }

  /// The photo's name, which isn't its file's in an Apple Photos library.
  pub fn name(&self, photo: &str) -> String {
    let shown = self.sources.iter().map(|source| source.shown(photo));
    let shown = shown.into_iter().find(|shown| *shown != photo).unwrap_or(photo);
    shown.rsplit('/').next().unwrap_or_default().to_string()
  }

  /// The photo's path without the folder that was added, which is mostly the same for all of them.
  pub fn short_path<'a>(&'a self, photo: &'a str) -> &'a str {
    let mut sources = self.sources.iter();
    sources.find_map(|source| source.shorten(photo)).unwrap_or(photo)
  }

  /// Whether something is going on, or has gone wrong, that `status` is about.
  pub fn is_busy(&self) -> bool {
    self.engine != EngineState::Ready || self.indexing.is_some() || self.status.text().is_some()
  }

  /// What's going on, or what has gone wrong.
  pub fn status(&self) -> String {
    match &self.engine {
      EngineState::Opening { is_downloading: true } => "downloading model, about 1 GB".into(),
      EngineState::Opening { is_downloading: false } => "loading model".into(),
      EngineState::Failed(error) => error.clone(),
      EngineState::Ready => self.status.text().unwrap_or_else(|| UP_TO_DATE.into()),
    }
  }

  /// Whether neither searching nor indexing works until `retry` helps.
  pub fn has_failed(&self) -> bool {
    matches!(self.engine, EngineState::Failed(_))
  }

  /// Tries again to get the models and open the index, if that failed. Everything is checked for changes after that.
  pub fn retry(&mut self, cx: &mut Context<Self>) {
    if self.has_failed()
      && let Some(retries) = &self.retries
      && retries.send(()).is_ok()
    {
      self.engine = EngineState::opening(&self.datadir);
      cx.notify();
    }
  }

  /// Reads the shapes that aren't known yet, in the background.
  pub fn measure(&mut self, photos: &[String]) {
    let new = |photo: &&String| !self.shapes.contains_key(*photo) && !self.measuring.contains(*photo);
    let new: Vec<String> = photos.iter().filter(new).cloned().collect();
    if new.is_empty() {
      return;
    }
    self.measuring.extend(new.iter().cloned());
    let updates = self.updates.clone();
    std::thread::spawn(move || {
      let _ = updates.unbounded_send(Update::Shapes(thumbs::shapes(&new)));
    });
  }

  /// Looks for photos of this source that changed after they were read for the window, in the background.
  fn find_edited(&self, source: &str) {
    let Some(source) = self.sources.iter().find(|other| other.path() == source) else {
      return;
    };
    let shapes = self.shapes.iter().map(|(photo, shape)| (photo, shape.version));
    let images = [&self.thumbs, &self.large, &self.full];
    let read = shapes.chain(images.into_iter().flat_map(Images::versions));
    let read: HashSet<(String, Version)> = read
      .filter(|(photo, _)| source.contains(photo))
      .map(|(photo, version)| (photo.clone(), version))
      .collect();
    if read.is_empty() {
      return;
    }
    let updates = self.updates.clone();
    std::thread::spawn(move || {
      let edited = read.into_iter().filter(|(photo, version)| {
        // One that's gone stays as it was: that's for the indexer to tell.
        Version::at(photo).is_some_and(|now| now != *version)
      });
      let edited: HashSet<String> = edited.map(|(photo, _)| photo).collect();
      if !edited.is_empty() {
        let shapes = thumbs::shapes(&edited.iter().cloned().collect::<Vec<_>>());
        let _ = updates.unbounded_send(Update::Edited(edited, shapes));
      }
    });
  }

  /// Whether quitting would leave an export unfinished that someone still wants.
  pub fn is_exporting(&self) -> bool {
    self.exports > 0 && !self.is_quitting
  }

  /// Nobody minds any longer that exports end with the app.
  pub fn give_up_exports(&mut self, cx: &mut Context<Self>) {
    self.is_quitting = true;
    cx.notify();
  }

  /// Copies the gallery's photos to a new folder, in the background.
  pub fn export(&mut self, photos: &[String], folder: PathBuf, cx: &mut Context<Self>) {
    let photos = self.with_turns(photos);
    let (options, updates) = (self.settings.export, self.updates.clone());
    self.exports += 1;
    self.export_status = Some(ExportStatus {
      text: format!("exporting 0/{}", photos.len()),
      ..Default::default()
    });
    std::thread::spawn(move || {
      let report = |status| {
        let _ = updates.unbounded_send(Update::Exporting(status));
      };
      let exported = export::export(&photos, &folder, options, |done| {
        report(ExportStatus {
          text: format!("exporting {}/{}", done + 1, photos.len()),
          ..Default::default()
        });
      });
      let status = match exported {
        Ok(exported) => {
          for failure in &exported.failed {
            eprintln!("couldn't export {failure}");
          }
          let folder = exported.folder.to_string_lossy().into_owned();
          let name = folder.rsplit('/').next().unwrap_or_default();
          let text = match exported.failed.as_slice() {
            [] => format!("exported {} → {name}", exported.files.len()),
            failed => format!(
              "couldn't copy {} of {} to {name}, such as {}",
              failed.len(),
              photos.len(),
              failed[0]
            ),
          };
          ExportStatus {
            text,
            is_done: exported.failed.is_empty(),
            folder: Some(folder),
          }
        }
        Err(error) => ExportStatus {
          text: format!("couldn't export: {error:#}"),
          ..Default::default()
        },
      };
      let _ = updates.unbounded_send(Update::Exported(status));
    });
    cx.notify();
  }

  fn with_turns(&self, photos: &[String]) -> Vec<export::Item> {
    let item = |photo: &String| export::Item {
      photo: photo.clone(),
      turns: self.turns(photo),
      name: self.name(photo),
    };
    photos.iter().map(item).collect()
  }

  /// Copies the photos as JPEGs of their full size, turned as they're shown. They're made in the background first.
  pub fn copy(&mut self, photos: &[String], cx: &mut Context<Self>) {
    if photos.is_empty() {
      return;
    }
    self.copies += 1;
    let (number, clipboard) = (self.copies, native::clipboard_count());
    let (photos, updates) = (self.with_turns(photos), self.updates.clone());
    let progress = move |done, count| ExportStatus {
      text: format!("copying {done}/{count}"),
      ..Default::default()
    };
    self.export_status = Some(progress(0, photos.len()));
    std::thread::spawn(move || {
      let options = export::Options {
        jpeg: true,
        longest: None,
      };
      let make = || -> anyhow::Result<Copied> {
        let folder = tempfile::Builder::new().prefix(COPIES).tempdir()?;
        let exported = export::export(&photos, &folder.path().join("photos"), options, |done| {
          let _ = updates.unbounded_send(Update::Exporting(progress(done + 1, photos.len())));
        })?;
        let picture = match exported.files.as_slice() {
          [file] => Some(std::fs::read(file)?),
          _ => None,
        };
        Ok(Copied {
          number,
          clipboard,
          _folder: folder,
          files: exported.files,
          picture,
          failed: exported.failed,
        })
      };
      let _ = updates.unbounded_send(match make() {
        Ok(copied) => Update::Copied(copied),
        Err(error) => Update::Exporting(ExportStatus {
          text: format!("couldn't copy: {error:#}"),
          ..Default::default()
        }),
      });
    });
    cx.notify();
  }

  /// Puts them on the clipboard, unless something newer is there or on its way.
  fn finish_copy(&mut self, copied: Copied, cx: &mut Context<Self>) {
    if copied.number != self.copies {
      return;
    }
    if copied.clipboard != native::clipboard_count() {
      self.export_status = None;
      return;
    }
    let count = copied.files.len();
    let text = match copied.failed.first() {
      None => format!("copied {count}"),
      Some(first) => format!("couldn't copy {}, such as {first}", copied.failed.len()),
    };
    let mut status = ExportStatus {
      text,
      is_done: copied.failed.is_empty(),
      folder: None,
    };
    // If none could be read, what's on the clipboard stays.
    if count > 0 && !native::copy_jpegs(&copied.files, copied.picture.as_deref()) {
      status.text = "couldn't copy: the clipboard didn't take it".into();
      status.is_done = false;
    }
    if count > 0 {
      self.copied.push_back(copied);
      if self.copied.len() > 2 {
        self.copied.pop_front();
      }
    }
    self.apply(Update::Exporting(status), cx);
  }

  pub fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
    match update {
      Update::Ready => {
        self.engine = EngineState::Ready;
        self.reindex();
        self.search(self.query.clone(), cx);
      }
      Update::Failed(error) => {
        eprintln!("couldn't open the index or the models: {error:#}");
        self.engine = EngineState::Failed(if engine::has_models(&self.datadir) {
          format!("{error:#}")
        } else {
          // Without the long address that comes before it.
          format!("couldn't download the model: {}", error.root_cause())
        });
      }
      Update::Shapes(shapes) => self.shapes.extend(shapes),
      Update::Edited(photos, shapes) => {
        self.shapes.extend(shapes);
        for images in [&mut self.thumbs, &mut self.large, &mut self.full] {
          for image in photos.iter().filter_map(|photo| images.forget(photo)) {
            cx.drop_image(image, None);
          }
        }
      }
      Update::Copied(copied) => self.finish_copy(copied, cx),
      Update::Exported(status) => {
        self.exports = self.exports.saturating_sub(1);
        self.apply(Update::Exporting(status), cx);
      }
      Update::Exporting(status) => {
        if status.is_done {
          let status = Some(status.clone());
          cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MENTIONED).await;
            let _ = this.update(cx, |this, cx| {
              if this.export_status == status {
                this.export_status = None;
                cx.notify();
              }
            });
          })
          .detach();
        }
        self.export_status = Some(status);
      }
      Update::Catalog(path, catalog) => match catalog {
        Ok(catalog) => {
          self.status.settle(&About::Reading(path.clone()));
          let mut kept = self.collected();
          // The search may be for photos like those that a gallery had.
          kept.extend(self.query.like.iter().flat_map(|like| like.photos.iter().cloned()));
          let kept: Vec<String> = kept.into_iter().collect();
          if let Some(source) = self.sources.iter_mut().find(|source| source.path() == path) {
            let now = catalog.now(&kept);
            *source = Source::Catalog(catalog);
            if !now.is_empty() {
              self.edit_collections(cx, |collections| collections.replace(&now));
              if let Some(like) = &mut self.query.like {
                like.replace(&now);
              }
            }
            self.watch();
            self.search(self.query.clone(), cx);
            self.index_next();
          }
        }
        Err(error) if self.is_there(&path) => self.status.fail(About::Reading(path), error),
        Err(_) => {}
      },
      Update::Scores(number, scores) => {
        if number == self.search_number {
          self.scores = scores;
        }
      }
      Update::Results(number, results) => {
        // An older search may finish after something has changed.
        if number == self.search_number {
          match results {
            Ok(found) => {
              self.status.settle(&About::Searching);
              self.results = found.photos;
              self.places = found.places;
              self.examples = found.examples;
              self.results_order = self.settings.order;
              self.results_layers = self.settings.layers.clone();
              self.results_query = self.query.clone();
            }
            Err(error) => {
              self.results.clear();
              self.results_query = self.query.clone();
              self.status.fail(About::Searching, error);
            }
          }
        }
      }
      Update::Grouped(number, grouped) => {
        if number == self.grouped.number {
          match grouped {
            Ok(found) => {
              self.status.settle(&About::Grouping);
              self.grouped.found = found;
              self.grouped.found_layers = self.grouped.layers.clone();
            }
            Err(error) => self.status.fail(About::Grouping, error),
          }
        }
      }
      Update::Upright(turns) => self.set_found_turns(turns, cx),
      Update::Changed(source) => {
        self.find_edited(&source);
        self.recheck(source);
      }
      Update::Missing(missing) => self.set_missing(missing, cx),
      Update::Moved(from, to, moved) => {
        self.is_changing_index = false;
        self.status.activity = Activity::Nothing;
        match moved {
          Ok(()) => self.finish_move(&from, &to, cx),
          Err(error) => self.status.fail(About::Moving(from), error),
        }
        self.index_next();
      }
      Update::Forgotten(what, forgotten) => {
        // Unless another source was removed in the meantime.
        if what == Forgotten::Removed && forgotten.is_ok() && !self.is_forgetting_due {
          self.settings.is_forgetting_due = false;
          self.save_settings();
        }
        self.is_changing_index = false;
        self.status.activity = Activity::Nothing;
        self.status.note(About::CleaningUp, forgotten);
        self.index_next();
      }
      Update::Power => {
        self.is_low_power = native::is_low_power();
        self.pause_or_go_on();
      }
      Update::Watching(started) => self.status.note(About::Watching, started),
      Update::Index(Message::Progress { scanned, total, .. }) => {
        self.status.activity = Activity::Busy(match total {
          Some(total) => format!("indexing {scanned}/{total}"),
          None => format!("indexing {scanned}"),
        });
      }
      Update::Index(Message::Facts { done, total }) => {
        self.status.activity = Activity::Busy(format!("analyzing {done}/{total}"));
      }
      Update::Index(Message::Rotations { done, total }) => {
        self.status.activity = Activity::Busy(format!("checking rotation {done}/{total}"));
      }
      Update::Index(Message::Warning { message }) => eprintln!("{message}"),
      Update::Index(Message::Done) => {
        if let Some((folder, _)) = &self.indexing {
          self.status.settle(&About::Indexing(folder.clone()));
        }
      }
      // It says no more after this.
      Update::Index(Message::Cancelled) => {}
      Update::IndexerExited => {
        let indexed = self.indexing.take();
        self.status.activity = Activity::Nothing;
        if let Some((folder, _)) = &indexed {
          // Nothing said so if the folders aren't watched.
          self.find_edited(folder);
        }
        if let Some((folder, mut child)) = indexed
          && let Err(error) = succeeded(child.wait())
          && self.is_there(&folder)
        {
          self.status.fail(About::Indexing(folder), error);
        }
        self.index_next();
        // Photos may be known now that weren't.
        self.grouped.layers.clear();
        self.search(self.query.clone(), cx);
      }
    }
    cx.notify();
  }

  fn request(&self) -> Request {
    let (checked, unchecked) = self
      .sources
      .iter()
      .filter(|source| !self.is_missing(source.path()))
      .cloned()
      .partition(|source| self.is_checked(source.path()));
    let missing = self.missing.values().flat_map(|missing| missing.folders.clone());
    Request {
      number: self.search_number,
      query: self.query.clone(),
      checked,
      unchecked,
      missing: missing.collect(),
      ignored: self.settings.ignored.clone(),
      limit: self.settings.results,
      order: self.settings.order,
      layers: self.settings.layers.clone(),
      hide_blank: self.settings.hide_blank,
      hide_duplicates: self.settings.hide_duplicates,
      turns: self.all_turns(),
    }
  }

  /// Keeps the files that another app wrote for the current search, as long as that's what is searched for.
  pub fn keep_dropped(&mut self, folder: tempfile::TempDir) {
    self.dropped = Some(folder);
  }

  pub fn search(&mut self, query: Query, cx: &mut Context<Self>) {
    // Words that narrow a search, and repeating it when something has changed, leave what it's like as it was.
    if query.like != self.query.like {
      self.dropped = None;
    }
    self.query = query;
    self.search_number += 1;
    let request = self.request();
    if request.query.is_empty() || request.checked.is_empty() {
      self.results.clear();
      self.results_query = request.query;
      self.status.settle(&About::Searching);
    } else {
      let _ = self.searches.send(request);
    }
    cx.notify();
  }

  pub fn add_folders(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
    for folder in folders {
      let folder = folder.to_string_lossy().into_owned();
      if !self.folders.contains(&folder) {
        if self.settings.ignored.contains(&folder) {
          self.settings.ignored.retain(|other| *other != folder);
          self.settings.ignored_at.remove(&folder);
          self.save_settings();
        }
        self.folders.push(folder.clone());
        self.sources.push(source(&folder));
        self.queue.push_back(folder);
      }
    }
    let saved = store::save(&self.folders, &self.folders_file);
    self.status.note(About::SavingFolders, saved);
    self.read_catalogs();
    self.watch();
    self.index_next();
    cx.notify();
  }

  /// Reads which photos the catalogs hold now, in the background.
  fn read_catalogs(&self) {
    for path in self.folders.iter().filter(|path| is_catalog(path)) {
      self.read_catalog(path.clone());
    }
  }

  fn read_catalog(&self, path: String) {
    let updates = self.updates.clone();
    std::thread::spawn(move || {
      let catalog = engine::scratch()
        .and_then(|scratch| Catalog::load(&path, &scratch))
        .map(Arc::new);
      let _ = updates.unbounded_send(Update::Catalog(path, catalog));
    });
  }

  /// Has the watcher watch what the settings say.
  fn watch(&self) {
    if let Some(watcher) = &self.watcher {
      watcher.set(self.sources.clone(), self.settings.ignored.clone(), self.settings.watch);
    }
  }

  pub fn set_watch(&mut self, watch: bool, cx: &mut Context<Self>) {
    if self.settings.watch != watch {
      self.settings.watch = watch;
      self.save_settings();
      self.watch();
      if watch {
        // For what changed in the meantime.
        self.reindex();
      }
      cx.notify();
    }
  }

  pub fn set_check_hours(&mut self, hours: Option<u32>, cx: &mut Context<Self>) {
    self.settings.check_hours = hours;
    self.save_settings();
    cx.notify();
  }

  fn check_regularly(cx: &mut Context<Self>) {
    cx.spawn(async move |this, cx| {
      loop {
        // By the clock rather than one long timer, which would stop while the Mac sleeps.
        cx.background_executor().timer(Duration::from_secs(60)).await;
        let checked = this.update(cx, |this, cx| {
          this.purge_ignored(SystemTime::now());
          if this.is_check_due(SystemTime::now()) {
            this.reindex();
            cx.notify();
          }
        });
        if checked.is_err() {
          return;
        }
      }
    })
    .detach();
  }

  /// Has what's known about ignored folders forgotten once it's too late to undo that.
  fn purge_ignored(&mut self, now: SystemTime) {
    let before = self.settings.ignored_at.len();
    self.settings.ignored_at.retain(|_, at| {
      // The clock may have been set back.
      let since = now.duration_since(*at).unwrap_or_else(|error| error.duration());
      since < IGNORED_KEPT
    });
    if self.settings.ignored_at.len() < before {
      self.save_settings();
      self.is_purge_due = true;
      self.interrupt();
      self.index_next();
    }
  }

  fn is_check_due(&self, now: SystemTime) -> bool {
    let (Some(hours), Some(checked)) = (self.settings.check_hours, self.checked) else {
      return false;
    };
    let is_idle = self.indexing.is_none() && self.queue.is_empty();
    let every = Duration::from_secs(3600) * hours.max(1);
    is_idle && now.duration_since(checked).is_ok_and(|time| time >= every)
  }

  /// What's missing of a source, if anything is.
  pub fn missing(&self, source: &str) -> Option<&Missing> {
    self.missing.get(source)
  }

  /// Whether nothing of a source is there.
  pub fn is_missing(&self, source: &str) -> bool {
    self.missing(source).is_some_and(|missing| missing.is_all)
  }

  /// Whether the source is there right now, in case its drive was just unplugged, which the sidebar shows.
  fn is_there(&self, path: &str) -> bool {
    let source = self.sources.iter().find(|source| source.path() == path);
    source.is_some_and(|source| !missing::missing(std::slice::from_ref(source)).contains_key(path))
  }

  fn set_missing(&mut self, missing: HashMap<String, Missing>, cx: &mut Context<Self>) {
    let old = std::mem::replace(&mut self.missing, missing);
    let gone = self.missing.iter().filter(|(_, missing)| missing.is_all);
    gone.for_each(|(source, _)| self.status.miss(source));
    // A drive that's back may have changed elsewhere.
    let is_back = |source: &String, old: &Missing| {
      let still = self.missing.get(source).map_or(&[][..], |missing| &missing.folders);
      old.folders.iter().any(|folder| !still.contains(folder))
    };
    let back: Vec<String> = old
      .iter()
      .filter(|(source, old)| is_back(source, old))
      .map(|(source, _)| source.clone())
      .collect();
    if !back.is_empty() {
      for images in [&mut self.thumbs, &mut self.large, &mut self.full] {
        images.retry();
      }
      self.measuring.clear();
    }
    for source in back {
      self.recheck(source);
    }
    self.search(self.query.clone(), cx);
  }

  /// Whether a missing source's own folder or catalog is what's missing, rather than all that a catalog lists.
  pub fn can_locate(&self, source: &str) -> bool {
    self
      .missing(source)
      .is_some_and(|missing| missing.folders.iter().any(|folder| folder == source))
  }

  /// Whether the folder can't be found now, even if others from the same catalog can.
  pub fn is_folder_missing(&self, place: &folders::Place) -> bool {
    self.missing(&place.source).is_some_and(|missing| {
      let mut folders = missing.folders.iter();
      folders.any(|folder| *folder == place.folder || folders::contains(folder, &place.folder))
    })
  }

  /// Takes a folder or catalog out of the app, and forgets what's known about its photos.
  pub fn remove(&mut self, source: &str, cx: &mut Context<Self>) {
    self.interrupt();
    self.folders.retain(|folder| folder != source);
    let removed = self.sources.iter().position(|other| other.path() == source);
    if let Some(removed) = removed.map(|index| self.sources.remove(index)) {
      // What's in no other source, as far as is known.
      let sources = &self.sources;
      let is_elsewhere = |folder: &String| {
        sources
          .iter()
          .any(|other| other.has_folder(folder) || other.indexed().is_none())
      };
      self
        .settings
        .ignored
        .retain(|folder| !removed.has_folder(folder) || is_elsewhere(folder));
    }
    self.settings.unchecked.retain(|other| other != source);
    self.queue.retain(|other| other != source);
    self.moves.retain(|(from, _)| from != source);
    self.missing.remove(source);
    let ignored = &self.settings.ignored;
    self.settings.ignored_at.retain(|folder, _| ignored.contains(folder));
    self.is_forgetting_due = true;
    self.settings.is_forgetting_due = true;
    // It may have been in an ignored folder.
    self.is_purge_due = true;
    let saved =
      store::save(&self.folders, &self.folders_file).and_then(|()| store::save(&self.settings, &self.settings_file));
    self.watch();
    self.index_next();
    self.status.note(About::SavingFolders, saved);
    self.status.keep_sources(&self.folders);
    self.search(self.query.clone(), cx);
  }

  /// Leaves a folder out of its sources: it's neither indexed nor searched. What's known about its photos is
  /// forgotten in a while.
  pub fn ignore(&mut self, folder: String, cx: &mut Context<Self>) {
    if self.folders.contains(&folder) || !self.sources.iter().any(|source| source.has_folder(&folder)) {
      let why = if self.folders.contains(&folder) {
        format!("{folder} is a source itself: uncheck or remove it")
      } else {
        format!("{folder} isn't in any source")
      };
      return self.refuse(why, cx);
    }
    if self.settings.ignored.contains(&folder) {
      return;
    }
    // The indexer goes on without it.
    let is_indexing = self.indexing.as_ref().is_some_and(|(path, _)| {
      let source = self.sources.iter().find(|source| source.path() == path);
      source.is_some_and(|source| source.has_folder(&folder))
    });
    self.settings.ignored_at.insert(folder.clone(), SystemTime::now());
    self.settings.ignored.push(folder);
    self.settings.ignored.sort();
    self.save_settings();
    if is_indexing {
      self.interrupt();
    }
    self.watch();
    self.search(self.query.clone(), cx);
  }

  pub fn stop_ignoring(&mut self, folder: &str, cx: &mut Context<Self>) {
    self.settings.ignored.retain(|other| other != folder);
    self.settings.ignored_at.remove(folder);
    self.save_settings();
    self.watch();
    let around = self.sources.iter().filter(|source| source.has_folder(folder));
    for source in around.map(|source| source.path().to_string()).collect::<Vec<_>>() {
      self.recheck(source);
    }
    self.search(self.query.clone(), cx);
  }

  pub fn set_condensed(&mut self, condensed: bool, cx: &mut Context<Self>) {
    self.settings.condensed = condensed;
    self.save_settings();
    cx.notify();
  }

  /// Has a source that's somewhere else now, or whose drive has another name, keep what's known about its photos.
  pub fn relocate(&mut self, from: String, to: String, cx: &mut Context<Self>) {
    if from == to || !self.folders.contains(&from) || self.moves.iter().any(|(other, _)| *other == from) {
      return;
    }
    self.status.settle(&About::Moving(from.clone()));
    self.moves.push_back((from, to));
    self.interrupt();
    self.index_next();
    cx.notify();
  }

  /// Changes the paths in everything that's saved, once they're changed in the index.
  fn finish_move(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
    let old = std::mem::take(&mut self.folders);
    self.folders = old.clone();
    upkeep::move_all(&mut self.folders, from, to);
    let sources = std::mem::take(&mut self.sources);
    let kept = |path: &String| sources.iter().find(|source| source.path() == path).cloned();
    self.sources = self
      .folders
      .iter()
      .map(|path| kept(path).unwrap_or_else(|| source(path)))
      .collect();
    upkeep::move_all(&mut self.settings.unchecked, from, to);
    upkeep::move_all(&mut self.settings.ignored, from, to);
    self.settings.ignored_at = std::mem::take(&mut self.settings.ignored_at)
      .into_iter()
      .map(|(folder, at)| (upkeep::moved(&folder, from, to).unwrap_or(folder), at))
      .collect();
    self.collections.move_photos(from, to);
    if let Some(like) = &mut self.query.like {
      like.move_photos(from, to);
    }
    for turns in [&mut self.turns, &mut self.found_turns] {
      *turns = std::mem::take(turns)
        .into_iter()
        .map(|(photo, turns)| (upkeep::moved(&photo, from, to).unwrap_or(photo), turns))
        .collect();
    }
    self.queue.retain(|path| self.folders.contains(path));
    self.missing.retain(|path, _| self.folders.contains(path));
    for images in [&mut self.thumbs, &mut self.large, &mut self.full] {
      images.retry();
    }
    self.measuring.clear();
    self.status.keep_sources(&self.folders);
    let saved = store::save(&self.folders, &self.folders_file)
      .and_then(|()| store::save(&self.settings, &self.settings_file))
      .and_then(|()| store::save(&self.collections, &self.collections_file))
      .and_then(|()| store::save(&self.turns, &self.turns_file));
    self.watch();
    // Also those inside it that were added by themselves.
    let new = old.iter().filter_map(|path| upkeep::moved(path, from, to));
    for path in new.collect::<Vec<_>>() {
      self.recheck(path);
    }
    self.status.note(About::SavingFolders, saved);
    self.search(self.query.clone(), cx);
  }

  /// Stops the indexer, and has it go on later. What it has done so far is kept.
  fn interrupt(&mut self) {
    if let Some((folder, child)) = &mut self.indexing
      // It stops once this closes.
      && child.stdin.take().is_some()
      && !self.queue.contains(folder)
    {
      self.queue.push_front(folder.clone());
    }
  }

  fn is_paused(&self) -> bool {
    self.is_low_power && self.settings.pause_in_low_power && !self.is_asked_for
  }

  /// Stops the indexer if it should pause now, and has it go on if it no longer should.
  fn pause_or_go_on(&mut self) {
    if self.is_paused() {
      self.interrupt();
    }
    self.index_next();
  }

  pub fn set_pause_in_low_power(&mut self, pause: bool, cx: &mut Context<Self>) {
    self.settings.pause_in_low_power = pause;
    self.save_settings();
    self.pause_or_go_on();
    cx.notify();
  }

  /// Checks one folder or catalog again, after any others that are waiting.
  fn recheck(&mut self, source: String) {
    if !self.folders.contains(&source) {
      return;
    }
    if is_catalog(&source) {
      self.read_catalog(source.clone());
    }
    if !self.queue.contains(&source) {
      self.queue.push_back(source);
    }
    self.index_next();
  }

  /// Checks all folders for changes now, even in Low Power Mode.
  pub fn update_index(&mut self, cx: &mut Context<Self>) {
    self.is_asked_for = true;
    self.retry(cx);
    self.reindex();
    cx.notify();
  }

  fn reindex(&mut self) {
    self.checked = Some(SystemTime::now());
    self.read_catalogs();
    self.queue = self.folders.iter().cloned().collect();
    self.index_next();
  }

  /// Starts the indexer on the next folder, unless it's running.
  fn index_next(&mut self) {
    if self.indexing.is_some() || self.engine != EngineState::Ready || self.is_changing_index {
      return;
    }
    if let Some((from, to)) = self.moves.pop_front() {
      self.is_changing_index = true;
      self.status.activity = Activity::Busy("updating the location".into());
      let updates = self.updates.clone();
      std::thread::spawn(move || {
        let moved = upkeep::move_folder(&from, &to);
        let _ = updates.unbounded_send(Update::Moved(from, to, moved));
      });
      return;
    }
    if self.is_forgetting_due
      // Otherwise this waits until all catalogs have been read, so as not to forget their photos.
      && let Some(folders) = self.sources.iter().map(Source::indexed).collect::<Option<Vec<_>>>()
    {
      self.is_forgetting_due = false;
      self.is_changing_index = true;
      self.status.activity = Activity::Busy("cleaning up".into());
      let folders = folders.into_iter().flatten().collect();
      let keep = self.collected();
      let updates = self.updates.clone();
      std::thread::spawn(move || {
        let _ = updates.unbounded_send(Update::Forgotten(
          Forgotten::Removed,
          upkeep::forget_others(&folders, &keep),
        ));
      });
      return;
    }
    if std::mem::take(&mut self.is_purge_due) {
      let ignored = self.to_purge();
      if !ignored.is_empty() {
        self.is_changing_index = true;
        self.status.activity = Activity::Busy("cleaning up".into());
        let (sources, keep) = (self.sources.clone(), self.collected());
        let updates = self.updates.clone();
        std::thread::spawn(move || {
          let forgotten = upkeep::forget_ignored(&ignored, &sources, &keep);
          let _ = updates.unbounded_send(Update::Forgotten(Forgotten::Ignored, forgotten));
        });
        return;
      }
    }
    if self.queue.is_empty() {
      self.is_asked_for = false;
      self.status.activity = Activity::Nothing;
      return;
    }
    if self.is_paused() {
      self.status.activity = Activity::Paused;
      return;
    }
    let Some(folder) = self.queue.pop_front() else { return };
    if self.is_missing(&folder) {
      return self.index_next();
    }
    match self.spawn_indexer(&folder) {
      Ok(child) => {
        self.status.activity = Activity::Busy("checking for changes".into());
        self.indexing = Some((folder, child));
      }
      Err(error) => {
        self.status.fail(About::Indexing(folder), error);
        self.index_next();
      }
    }
  }

  /// The ignored folders that it's too late to undo that for.
  fn to_purge(&self) -> Vec<String> {
    let ignored = self.settings.ignored.iter();
    ignored
      .filter(|folder| !self.settings.ignored_at.contains_key(*folder))
      .cloned()
      .collect()
  }

  /// The photos in Selects and galleries. Searches for photos like those need to know them, wherever they are.
  fn collected(&self) -> HashSet<String> {
    let galleries = self.collections.galleries.iter().flat_map(|gallery| &gallery.photos);
    galleries.chain(&self.collections.selects).cloned().collect()
  }

  fn spawn_indexer(&self, folder: &str) -> anyhow::Result<Child> {
    // At "utility" priority it uses an idle Mac fully but gives way to apps. "Background" is over ten times slower.
    let mut child = Command::new("/usr/sbin/taskpolicy")
      .args(["-c", "utility"])
      .arg(std::env::current_exe()?)
      .args(["index", folder, "--upright"])
      .args(self.settings.needs_facts().then_some("--facts"))
      .args(
        self
          .settings
          .ignored
          .iter()
          .map(|ignored| format!("--ignore={ignored}")),
      )
      // It stops once this closes, which happens when the app quits, however it quits.
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .spawn()?;
    if let Some(stdout) = child.stdout.take() {
      let updates = self.updates.clone();
      std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
          if let Ok(message) = serde_json::from_str(&line) {
            let _ = updates.unbounded_send(Update::Index(message));
          }
        }
        report_turns(&updates);
        let _ = updates.unbounded_send(Update::IndexerExited);
      });
    }
    Ok(child)
  }
}

#[cfg(test)]
mod tests {
  // GPUI's glob import would otherwise replace it.
  use core::prelude::v1::test;

  use super::*;

  #[test]
  fn searches_only_in_what_is_checked() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("folders.json"), r#"["/a", "/b"]"#).unwrap();
    // As saved before there were filters.
    std::fs::write(
      directory.path().join("settings.json"),
      r#"{"row_height": 200.0, "unchecked": ["/a"]}"#,
    )
    .unwrap();
    let library = Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    let paths = |sources: &[Source]| {
      sources
        .iter()
        .map(|source| source.path().to_string())
        .collect::<Vec<_>>()
    };
    let request = library.request();
    assert_eq!(
      (paths(&request.checked), paths(&request.unchecked)),
      (vec!["/b".into()], vec!["/a".into()])
    );
    assert_eq!((request.limit, library.settings.row_height), (500, 200.0));
  }

  #[test]
  fn opens_with_damaged_settings_and_keeps_them() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("settings.json"), "{").unwrap();
    let library = Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    assert_eq!(library.settings, Settings::default());
    assert_eq!(std::fs::read(directory.path().join("settings.damaged")).unwrap(), b"{");
  }

  #[test]
  fn low_power_mode_pauses_indexing_unless_it_was_asked_for() {
    let directory = tempfile::tempdir().unwrap();
    let mut library = Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    library.engine = EngineState::Ready;
    // Stands in for the indexer: it ends when its stdin closes, as the indexer does.
    let indexer = Command::new("/bin/cat").stdin(Stdio::piped()).spawn().unwrap();
    library.indexing = Some(("/a".into(), indexer));
    library.queue.push_back("/b".into());
    library.is_low_power = true;
    library.pause_or_go_on();
    library.pause_or_go_on();
    assert_eq!(library.queue, ["/a", "/b"]);
    let (_, mut indexer) = library.indexing.take().unwrap();
    assert!(indexer.wait().unwrap().success());
    library.index_next();
    assert!(library.indexing.is_none());
    assert_eq!(library.status.activity, Activity::Paused);

    library.is_asked_for = true;
    assert!(!library.is_paused());
    library.is_asked_for = false;
    library.settings.pause_in_low_power = false;
    assert!(!library.is_paused());
    // With nothing left to do, there's nothing to pause.
    library.queue.clear();
    library.index_next();
    assert_eq!(library.status.text(), None);
  }

  #[::gpui::test]
  fn an_error_is_shown_until_what_failed_works(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().to_string_lossy().into_owned();
    std::fs::write(directory.path().join("folders.json"), format!("[{folder:?}]")).unwrap();
    let library = cx.new(|_| Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap());
    library.update(cx, |library, cx| {
      library.engine = EngineState::Ready;
      // A search that fails, and then one that works.
      let number = library.search_number;
      library.apply(Update::Results(number, Err("no such photo".into())), cx);
      assert_eq!(library.status(), "no such photo");
      library.apply(Update::Results(number, Ok(Found::default())), cx);
      assert_eq!(library.status(), UP_TO_DATE);

      // Neither another source nor a search changes that this one couldn't be indexed.
      let run = |library: &mut Library, source: &str, program: &str| {
        let indexer = Command::new(program).stdin(Stdio::null()).spawn().unwrap();
        library.indexing = Some((source.into(), indexer));
      };
      let failed = format!("Couldn't index {folder}: it ended early, with exit status: 1");
      run(library, &folder, "/usr/bin/false");
      library.apply(Update::IndexerExited, cx);
      run(library, "/b", "/usr/bin/true");
      let progress = |done, total| Update::Index(Message::Facts { done, total });
      library.apply(progress(1, 2), cx);
      assert_eq!(library.status(), format!("analyzing 1/2 · {failed}"));
      library.apply(Update::Index(Message::Done), cx);
      library.apply(Update::IndexerExited, cx);
      library.apply(Update::Results(library.search_number, Ok(Found::default())), cx);
      assert_eq!(library.status(), failed);
      run(library, &folder, "/usr/bin/true");
      library.apply(Update::Index(Message::Done), cx);
      library.apply(Update::IndexerExited, cx);
      assert!(!library.is_busy());

      library.ignore("/c".into(), cx);
      assert_eq!(library.status(), "/c isn't in any source");
    });
    cx.executor().advance_clock(MENTIONED * 2);
    cx.run_until_parked();
    assert!(!library.read_with(cx, |library, _| library.is_busy()));
  }

  #[::gpui::test]
  fn tries_again_to_open_the_engine_when_asked_to(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let (updates, mut received) = unbounded();
    let (retries, retries_rx) = mpsc::channel();
    let library = cx.new(|_| Library::load(directory.path(), mpsc::channel().0, updates.clone()).unwrap());
    library.update(cx, |library, _| library.retries = Some(retries));
    // Stands in for the search thread. The network is back for the third try.
    let tries = std::sync::atomic::AtomicUsize::new(0);
    let thread = std::thread::spawn(move || {
      let open = || match tries.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
        2 => Ok(()),
        _ => Err(anyhow::anyhow!("no network").context("cannot list the files")),
      };
      keep_opening(open, &retries_rx, &updates)
    });
    let status =
      |cx: &mut ::gpui::TestAppContext| library.read_with(cx, |library, _| (library.status(), library.has_failed()));
    for by_updating in [false, true] {
      let failed = ::futures::executor::block_on(received.next()).unwrap();
      assert!(matches!(failed, Update::Failed(_)));
      library.update(cx, |library, cx| library.apply(failed, cx));
      assert_eq!(status(cx), ("couldn't download the model: no network".into(), true));
      library.update(cx, |library, cx| {
        if by_updating {
          library.update_index(cx);
        } else {
          library.retry(cx);
          // Only once.
          library.retry(cx);
        }
      });
      assert_eq!(status(cx), ("downloading model, about 1 GB".into(), false));
    }
    assert_eq!(thread.join().unwrap(), Some(()));
  }

  #[::gpui::test]
  fn an_edited_photo_is_read_again(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().to_string_lossy().into_owned();
    std::fs::write(directory.path().join("folders.json"), format!("[{folder:?}]")).unwrap();
    let [edited, other] = ["a.png", "b.png"].map(|name| format!("{folder}/{name}"));
    let save = |photo: &String, width, height| image::RgbaImage::new(width, height).save(photo).unwrap();
    let (updates, mut received) = unbounded();
    let library = cx.new(|_| Library::load(directory.path(), mpsc::channel().0, updates).unwrap());
    let shown = |photo: &String, cx: &mut ::gpui::TestAppContext| {
      library.update(cx, |library, cx| library.small_image(photo, cx));
      cx.run_until_parked();
      library.update(cx, |library, cx| {
        let image = library.small_image(photo, cx).unwrap().size(0);
        (library.size(photo).unwrap(), (image.width.0, image.height.0))
      })
    };
    for photo in [&edited, &other] {
      save(photo, 40, 20);
      library.update(cx, |library, _| library.measure(std::slice::from_ref(photo)));
      let shapes = ::futures::executor::block_on(received.next()).unwrap();
      library.update(cx, |library, cx| library.apply(shapes, cx));
      assert_eq!(shown(photo, cx), ((40, 20), (40, 20)));
    }
    save(&edited, 20, 60);
    library.update(cx, |library, _| library.find_edited(&folder));
    let found = ::futures::executor::block_on(received.next()).unwrap();
    assert!(matches!(&found, Update::Edited(photos, _) if *photos == HashSet::from([edited.clone()])));
    library.update(cx, |library, cx| library.apply(found, cx));
    assert_eq!(shown(&edited, cx), ((20, 60), (20, 60)));
    // The other one is still here.
    assert!(library.read_with(cx, |library, _| library.thumbs.peek(&other).is_some()));
  }

  #[test]
  fn removes_only_old_copies() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["rclip-mac-copied-x", "other"] {
      std::fs::create_dir(directory.path().join(name)).unwrap();
      std::fs::write(directory.path().join(name).join("a.jpg"), "").unwrap();
    }
    let left = || std::fs::read_dir(directory.path()).unwrap().count();
    remove_copies(directory.path(), SystemTime::now());
    assert_eq!(left(), 2);
    remove_copies(directory.path(), SystemTime::now() + COPIES_KEPT * 2);
    assert_eq!(left(), 1);
    assert!(directory.path().join("other/a.jpg").exists());
  }

  #[::gpui::test]
  fn a_moved_source_keeps_everything_about_its_photos(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let write = |name: &str, json: &str| std::fs::write(directory.path().join(name), json).unwrap();
    write("folders.json", r#"["/old", "/b", "/old/in"]"#);
    write("settings.json", r#"{"unchecked": ["/old"]}"#);
    write(
      "collections.json",
      r#"{"selects": ["/old/1.jpg", "/b/2.jpg"], "galleries": [{"name": "x", "photos": ["/old/in/3.jpg"]}]}"#,
    );
    write("turns.json", r#"{"/old/1.jpg": 1, "/b/2.jpg": 2}"#);
    let load = || Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    let library = cx.new(|_| load());
    library.update(cx, |library, cx| {
      // Stands in for the indexer, which has to stop first.
      let indexer = Command::new("/bin/cat").stdin(Stdio::piped()).spawn().unwrap();
      library.indexing = Some(("/b".into(), indexer));
      library.relocate("/old".into(), "/new".into(), cx);
      assert!(!library.is_changing_index && library.moves.len() == 1);
      assert_eq!(library.queue, ["/b"]);
      assert!(library.indexing.as_mut().unwrap().1.wait().unwrap().success());

      library.query.like = Some(library.collections.galleries[0].clone());
      library.apply(Update::Moved("/old".into(), "/new".into(), Ok(())), cx);
      assert_eq!(library.queue, ["/b", "/new", "/new/in"]);
      // The search goes on with the photos where they are now.
      assert_eq!(library.query.like.as_ref(), Some(&library.collections.galleries[0]));
    });
    let saved = load();
    assert_eq!(saved.folders, ["/new", "/b", "/new/in"]);
    assert_eq!(saved.settings.unchecked, ["/new"]);
    assert_eq!(saved.collections.selects, ["/new/1.jpg", "/b/2.jpg"]);
    assert_eq!(saved.collections.galleries[0].photos, ["/new/in/3.jpg"]);
    assert_eq!(
      (saved.turns("/new/1.jpg"), saved.turns("/b/2.jpg")),
      (Turns::Once, Turns::Twice)
    );
    assert_eq!(saved.turns.len(), 2);
  }

  #[::gpui::test]
  fn an_edited_photo_of_a_photos_library_stays_in_galleries_and_the_search(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("folders.json"), r#"["/x.photoslibrary"]"#).unwrap();
    let library = cx.new(|_| Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap());
    let id = "0A1B2C3D-0000-0000-0000-000000000000";
    let before = format!("/x.photoslibrary/originals/0/{id}.heic");
    let after = format!("/x.photoslibrary/resources/renders/0/{id}_1_201_a.heic");
    let gallery = |photo: &String| crate::collections::Gallery {
      name: "x".into(),
      photos: vec![photo.clone()],
    };
    library.update(cx, |library, cx| {
      library.collections.selects = vec![before.clone()];
      library.query.like = Some(gallery(&before));
      let names = HashMap::from([(after.clone(), "/x.photoslibrary/2026/01/1.heic".into())]);
      let catalog = Catalog::of_library("/x.photoslibrary", names, HashSet::new());
      library.apply(Update::Catalog("/x.photoslibrary".into(), Ok(catalog.into())), cx);
      assert_eq!(library.collections.selects, std::slice::from_ref(&after));
      assert_eq!(library.query.like, Some(gallery(&after)));
    });
  }

  #[::gpui::test]
  fn a_removed_source_is_gone_for_good(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("folders.json"), r#"["/a", "/b", "/c.lrcat"]"#).unwrap();
    std::fs::write(directory.path().join("settings.json"), r#"{"unchecked": ["/a", "/b"]}"#).unwrap();
    let load = || Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    let library = cx.new(|_| load());
    library.update(cx, |library, cx| {
      let indexer = Command::new("/bin/cat").stdin(Stdio::piped()).spawn().unwrap();
      library.indexing = Some(("/a".into(), indexer));
      library.queue.push_back("/b".into());
      library.engine = EngineState::Ready;
      library.remove("/a", cx);
      // It was being indexed, which stops, and doesn't start again.
      assert!(library.indexing.take().unwrap().1.wait().unwrap().success());
      assert_eq!(library.queue, ["/b"]);
      // Nothing is forgotten before it's known what the catalog has.
      assert!(library.is_forgetting_due && !library.is_changing_index);
    });
    let saved = load();
    assert_eq!(saved.folders, ["/b", "/c.lrcat"]);
    assert_eq!(saved.settings.unchecked, ["/b"]);
    // If the app quits before that, it's for the next run.
    assert!(saved.is_forgetting_due);
    // A catalog without photos has nothing to wait for, once it's read.
    assert_eq!(source("/c.lrcat").indexed(), None);
    let empty = Catalog::of_library("/c.lrcat", HashMap::new(), HashSet::new());
    assert_eq!(Source::Catalog(empty.into()).indexed(), Some(Vec::new()));
    library.update(cx, |library, cx| {
      library.engine = EngineState::opening(directory.path());
      library.is_forgetting_due = false;
      library.apply(Update::Forgotten(Forgotten::Ignored, Ok(())), cx);
      library.apply(
        Update::Forgotten(Forgotten::Removed, Err(anyhow::anyhow!("locked"))),
        cx,
      );
      assert!(load().is_forgetting_due);
      library.apply(Update::Forgotten(Forgotten::Removed, Ok(())), cx);
      assert!(!load().is_forgetting_due);
    });
  }

  #[::gpui::test]
  fn ignored_folders_are_left_out(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("folders.json"), r#"["/a", "/b", "/a/3/own"]"#).unwrap();
    let load = || Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    let library = cx.new(|_| load());
    library.update(cx, |library, cx| {
      // Neither is a folder in a source.
      library.ignore("/a/3/own".into(), cx);
      library.ignore("/c/1".into(), cx);
      assert!(library.settings.ignored.is_empty());
      for folder in ["/b/2", "/a/3", "/a/1", "/a/1"] {
        library.ignore(folder.into(), cx);
      }
      assert_eq!(load().request().ignored, ["/a/1", "/a/3", "/b/2"]);
      // The indexer stops if it's in the way, and goes on without the folder.
      let indexer = Command::new("/bin/cat").stdin(Stdio::piped()).spawn().unwrap();
      library.indexing = Some(("/a".into(), indexer));
      library.ignore("/b/4".into(), cx);
      assert!(library.queue.is_empty());
      library.ignore("/a/5".into(), cx);
      assert!(library.indexing.take().unwrap().1.wait().unwrap().success());
      assert_eq!(library.queue, ["/a"]);
      library.stop_ignoring("/b/4", cx);
      assert_eq!(library.queue, ["/a", "/b"]);
      // Adding one, or removing what it's in, is the end of that.
      library.add_folders(vec!["/a/1".into()], cx);
      library.remove("/b", cx);
    });
    assert_eq!(load().settings.ignored, ["/a/3", "/a/5"]);
  }

  #[::gpui::test]
  fn an_ignored_folder_is_forgotten_unless_thats_undone_soon(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let write = |name: &str, json: &str| std::fs::write(directory.path().join(name), json).unwrap();
    write("folders.json", r#"["/a"]"#);
    write("settings.json", r#"{"ignored": ["/a/old"]}"#);
    let load = || Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    let library = cx.new(|_| load());
    let minutes = |minutes: u64| SystemTime::now() + Duration::from_secs(60 * minutes);
    library.update(cx, |library, cx| {
      // Ignored by an earlier run.
      assert!(library.is_purge_due);
      library.is_purge_due = false;
      library.ignore("/a/1".into(), cx);
      library.ignore("/a/2".into(), cx);
      library.purge_ignored(minutes(4));
      assert!(!library.is_purge_due);
      // It's still possible after opening the app again.
      assert_eq!(load().to_purge(), ["/a/old"]);

      library.stop_ignoring("/a/1", cx);
      assert_eq!(library.queue, ["/a"]);
      library.purge_ignored(minutes(6));
      assert!(library.is_purge_due);
      assert_eq!(library.to_purge(), ["/a/2", "/a/old"]);
      assert_eq!(load().to_purge(), ["/a/2", "/a/old"]);

      // Its photos are indexed again after that.
      library.queue.clear();
      library.stop_ignoring("/a/2", cx);
      assert_eq!(library.queue, ["/a"]);
      assert_eq!(library.to_purge(), ["/a/old"]);
    });
  }

  #[test]
  fn a_grouped_collection_keeps_its_groups_until_its_grouped_again() {
    let strings = |photos: &[&str]| photos.iter().map(|photo| photo.to_string()).collect::<Vec<_>>();
    let place = |stack, group| Place { stack, group };
    let mut grouped = Grouped {
      found: Found {
        photos: strings(&["1", "4", "2", "3"]),
        places: vec![place(0, Some(0)), place(0, Some(0)), place(1, Some(0)), place(2, None)],
        examples: Vec::new(),
      },
      ..Grouped::default()
    };
    grouped.change(&strings(&["5", "2", "3", "4"]));
    assert_eq!(grouped.found.photos, ["4", "2", "3", "5"]);
    let places = [place(0, Some(0)), place(1, Some(0)), place(2, None), place(3, None)];
    assert_eq!(grouped.found.places, places);
  }

  #[::gpui::test]
  fn a_missing_drive_is_left_out_until_its_back(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
      directory.path().join("folders.json"),
      r#"["/a", "/Volumes/Gone/b", "/Volumes/Gone/c"]"#,
    )
    .unwrap();
    std::fs::write(
      directory.path().join("settings.json"),
      r#"{"unchecked": ["/Volumes/Gone/c"]}"#,
    )
    .unwrap();
    let library = Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    let library = cx.new(|_| library);
    library.update(cx, |library, cx| {
      let paths = |sources: &[Source]| -> Vec<String> { sources.iter().map(|source| source.path().into()).collect() };
      library.apply(Update::Missing(missing::missing(&library.sources)), cx);
      // "/a" is missing too, but on no drive.
      assert!(library.is_missing("/a") && library.missing("/a").unwrap().drives.is_empty());
      assert!(library.is_missing("/Volumes/Gone/b"));
      // Nor are the folders inside it there to open.
      let place = |folder: &str| folders::Place {
        source: "/Volumes/Gone/b".into(),
        folder: folder.into(),
      };
      assert!(library.is_folder_missing(&place("/Volumes/Gone/b")));
      assert!(library.is_folder_missing(&place("/Volumes/Gone/b/2025")));
      assert!(!library.is_folder_missing(&place("/Volumes/Gone/bc")));
      let request = library.request();
      assert!(request.checked.is_empty() && request.unchecked.is_empty());
      assert_eq!(request.missing.len(), 3);
      assert!(library.queue.is_empty());

      library.apply(Update::Missing(HashMap::new()), cx);
      let request = library.request();
      assert_eq!(paths(&request.checked), ["/a", "/Volumes/Gone/b"]);
      // It's as it was before.
      assert_eq!(paths(&request.unchecked), ["/Volumes/Gone/c"]);
      assert!(request.missing.is_empty());
      // And they're checked for changes.
      assert_eq!(library.queue.len(), 3);
    });
  }
}
