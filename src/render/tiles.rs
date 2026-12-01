use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use image::RgbaImage;

use crate::avatars::author_color;
use crate::git::Commit;
use crate::graph::Row;
use crate::render::kitty::{self, IdAllocator, ImageId};
use crate::render::pixels::{Geometry, NodeLook, draw_window};

pub const TILE_COMMITS: usize = 16;
const KEPT_TILES: usize = 16;

pub type Avatars = HashMap<String, Arc<RgbaImage>>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub id: ImageId,
    pub cols: u16,
}

#[derive(Default)]
pub struct TileLookup {
    pub tiles: HashMap<usize, Placed>,
    pub row_lines: u16,
}

impl TileLookup {
    pub fn line(&self, commit: usize, line: u16) -> Option<(Placed, u16)> {
        if line >= self.row_lines {
            return None;
        }
        let placed = self.tiles.get(&(commit / TILE_COMMITS)).copied()?;
        let row = (commit % TILE_COMMITS) as u16 * self.row_lines + line;
        Some((placed, row))
    }
}

pub fn email_key(email: &str) -> String {
    email.trim().to_lowercase()
}

struct Tile {
    placed: Placed,
    lanes: usize,
    count: usize,
    avatars: usize,
    generation: u64,
}

pub struct TileJob {
    generation: u64,
    index: usize,
    lanes: usize,
    rows: Vec<Row>,
    looks: Vec<(Option<Arc<RgbaImage>>, usize)>,
    avatars: usize,
}

pub struct RenderedTile {
    generation: u64,
    index: usize,
    lanes: usize,
    count: usize,
    avatars: usize,
    png: Vec<u8>,
}

fn render(job: TileJob, geometry: Geometry) -> RenderedTile {
    let nodes: Vec<NodeLook> = job
        .looks
        .iter()
        .map(|(avatar, color)| NodeLook {
            avatar: avatar.as_deref(),
            author_color: *color,
        })
        .collect();
    let image = draw_window(&job.rows, &nodes, job.lanes, geometry, &[]);
    RenderedTile {
        generation: job.generation,
        index: job.index,
        lanes: job.lanes,
        count: job.rows.len(),
        avatars: job.avatars,
        png: kitty::encode_png(&image),
    }
}

struct Worker {
    jobs: Sender<TileJob>,
    done: Receiver<RenderedTile>,
}

impl Worker {
    fn start(geometry: Geometry) -> Worker {
        let (jobs, job_receiver) = channel::<TileJob>();
        let (done_sender, done) = channel();
        thread::spawn(move || {
            for job in job_receiver {
                if done_sender.send(render(job, geometry)).is_err() {
                    return;
                }
            }
        });
        Worker { jobs, done }
    }
}

pub struct GraphImages {
    geometry: Geometry,
    row_lines: u16,
    ids: IdAllocator,
    tiles: HashMap<usize, Tile>,
    in_flight: HashSet<usize>,
    wanted_lanes: HashMap<usize, usize>,
    writes: String,
    deletes: Vec<ImageId>,
    generation: u64,
    worker: Worker,
}

pub struct History<'a> {
    pub rows: &'a [Row],
    pub commits: &'a [Commit],
    pub avatars: &'a Avatars,
}

impl GraphImages {
    pub fn new(geometry: Geometry, row_lines: u16, seed: u32) -> GraphImages {
        GraphImages {
            geometry,
            row_lines: row_lines.max(1),
            ids: IdAllocator::starting_at(seed),
            tiles: HashMap::new(),
            in_flight: HashSet::new(),
            wanted_lanes: HashMap::new(),
            writes: String::new(),
            deletes: Vec::new(),
            generation: 0,
            worker: Worker::start(geometry),
        }
    }

    pub fn forget_history(&mut self) {
        self.generation += 1;
        self.in_flight.clear();
        self.wanted_lanes.clear();
        let old: Vec<ImageId> = self.tiles.drain().map(|(_, tile)| tile.placed.id).collect();
        self.deletes.extend(old);
    }

    pub fn lookup(&self) -> TileLookup {
        TileLookup {
            tiles: self
                .tiles
                .iter()
                .map(|(index, tile)| (*index, tile.placed))
                .collect(),
            row_lines: self.row_lines,
        }
    }

    pub fn take_writes(&mut self) -> String {
        std::mem::take(&mut self.writes)
    }

    pub fn take_deletes(&mut self) -> String {
        self.deletes.drain(..).map(kitty::delete).collect()
    }

    pub fn delete_everything(&mut self) -> String {
        self.forget_history();
        self.take_deletes()
    }

    pub fn prepare(&mut self, history: &History, visible: Range<usize>, lane_cap: usize) {
        if history.rows.is_empty() || visible.is_empty() {
            return;
        }
        let first = visible.start / TILE_COMMITS;
        let last = (visible.end.min(history.rows.len()).max(1) - 1) / TILE_COMMITS;
        for index in first..=last {
            let lanes = Self::lanes_for(history, index, lane_cap);
            self.wanted_lanes.insert(index, lanes);
            self.ensure_visible(history, index, lanes);
        }
        for index in [first.checked_sub(1), Some(last + 1)].into_iter().flatten() {
            let lanes = Self::lanes_for(history, index, lane_cap);
            self.wanted_lanes.insert(index, lanes);
            self.prefetch(history, index, lanes);
        }
        self.evict(first, last);
    }

    fn lanes_for(history: &History, index: usize, lane_cap: usize) -> usize {
        history.rows[Self::tile_range(history, index)]
            .iter()
            .map(|row| row.width)
            .max()
            .unwrap_or(1)
            .clamp(1, lane_cap.max(1))
    }

    pub fn poll(&mut self) -> bool {
        let finished: Vec<RenderedTile> = self.worker.done.try_iter().collect();
        let mut changed = false;
        for rendered in finished {
            if rendered.generation != self.generation {
                continue;
            }
            self.in_flight.remove(&rendered.index);
            if self.wanted_lanes.get(&rendered.index) != Some(&rendered.lanes) {
                continue;
            }
            let better = self.tiles.get(&rendered.index).is_none_or(|tile| {
                tile.generation != rendered.generation
                    || tile.lanes != rendered.lanes
                    || rendered.count > tile.count
                    || rendered.avatars > tile.avatars
            });
            if better {
                self.install(rendered);
                changed = true;
            }
        }
        changed
    }

    pub fn busy(&self) -> bool {
        !self.in_flight.is_empty()
    }

    fn tile_range(history: &History, index: usize) -> Range<usize> {
        let start = index * TILE_COMMITS;
        let end = (start + TILE_COMMITS).min(history.rows.len());
        start.min(end)..end
    }

    fn job(&self, history: &History, index: usize, lanes: usize) -> Option<TileJob> {
        let range = Self::tile_range(history, index);
        if range.is_empty() {
            return None;
        }
        let looks: Vec<(Option<Arc<RgbaImage>>, usize)> = history.commits[range.clone()]
            .iter()
            .map(|commit| {
                (
                    history
                        .avatars
                        .get(&email_key(&commit.author.email))
                        .cloned(),
                    author_color(&commit.author.email),
                )
            })
            .collect();
        let avatars = looks.iter().filter(|(avatar, _)| avatar.is_some()).count();
        Some(TileJob {
            generation: self.generation,
            index,
            lanes,
            rows: history.rows[range].to_vec(),
            looks,
            avatars,
        })
    }

    fn avatars_in(history: &History, index: usize) -> usize {
        history.commits[Self::tile_range(history, index)]
            .iter()
            .filter(|commit| {
                history
                    .avatars
                    .contains_key(&email_key(&commit.author.email))
            })
            .count()
    }

    fn ensure_visible(&mut self, history: &History, index: usize, lanes: usize) {
        let count = Self::tile_range(history, index).len();
        let current = self.tiles.get(&index).map(|tile| {
            (
                tile.generation == self.generation && tile.lanes == lanes && tile.count >= count,
                tile.avatars,
            )
        });
        match current {
            Some((true, avatars)) => {
                if Self::avatars_in(history, index) > avatars {
                    self.send(history, index, lanes);
                }
            }
            _ => {
                if let Some(job) = self.job(history, index, lanes) {
                    self.install(render(job, self.geometry));
                }
            }
        }
    }

    fn prefetch(&mut self, history: &History, index: usize, lanes: usize) {
        let fresh = self.tiles.get(&index).is_some_and(|tile| {
            tile.generation == self.generation
                && tile.lanes == lanes
                && tile.count >= Self::tile_range(history, index).len()
        });
        if !fresh {
            self.send(history, index, lanes);
        }
    }

    fn send(&mut self, history: &History, index: usize, lanes: usize) {
        if self.in_flight.contains(&index) {
            return;
        }
        if let Some(job) = self.job(history, index, lanes)
            && self.worker.jobs.send(job).is_ok()
        {
            self.in_flight.insert(index);
        }
    }

    fn install(&mut self, rendered: RenderedTile) {
        if rendered.png.is_empty() {
            return;
        }
        let id = self.ids.next_id();
        let cols = (rendered.lanes * self.geometry.lane_cells) as u16;
        let rows = rendered.count as u16 * self.row_lines;
        self.writes
            .push_str(&kitty::transmit(id, &rendered.png, cols, rows));
        let tile = Tile {
            placed: Placed { id, cols },
            lanes: rendered.lanes,
            count: rendered.count,
            avatars: rendered.avatars,
            generation: rendered.generation,
        };
        if let Some(old) = self.tiles.insert(rendered.index, tile) {
            self.deletes.push(old.placed.id);
        }
    }

    fn evict(&mut self, first: usize, last: usize) {
        if self.tiles.len() <= KEPT_TILES {
            return;
        }
        let distance = |index: usize| {
            if index < first {
                return first - index;
            }
            index.saturating_sub(last)
        };
        let mut indexes: Vec<usize> = self.tiles.keys().copied().collect();
        indexes.sort_by_key(|index| std::cmp::Reverse(distance(*index)));
        let excess = self.tiles.len() - KEPT_TILES;
        for index in indexes.into_iter().take(excess) {
            if let Some(tile) = self.tiles.remove(&index) {
                self.deletes.push(tile.placed.id);
                self.wanted_lanes.remove(&index);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Person;
    use crate::graph::Layout;

    const GEOMETRY: Geometry = Geometry {
        cell_w: 4.0,
        cell_h: 8.0,
        lane_cells: 2,
    };

    fn history(count: usize) -> (Vec<Row>, Vec<Commit>) {
        let mut layout = Layout::new();
        let commits: Vec<Commit> = (0..count)
            .map(|index| {
                let parents = if index + 1 == count {
                    Vec::new()
                } else {
                    vec![format!("c{}", index + 1)]
                };
                let person = Person {
                    name: "Ada".to_string(),
                    email: "Ada@Example.com ".to_string(),
                    time: 0,
                };
                Commit {
                    hash: format!("c{index}"),
                    parents,
                    author: person.clone(),
                    committer: person,
                    subject: String::new(),
                }
            })
            .collect();
        let rows = commits
            .iter()
            .map(|commit| layout.push(&commit.hash, &commit.parents))
            .collect();
        (rows, commits)
    }

    fn wait_for_worker(images: &mut GraphImages) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while images.busy() && std::time::Instant::now() < deadline {
            images.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn lookup_maps_a_commit_line_to_its_tile_row() {
        let lookup = TileLookup {
            tiles: HashMap::from([(
                1,
                Placed {
                    id: ImageId::new(5),
                    cols: 4,
                },
            )]),
            row_lines: 2,
        };
        let (placed, row) = lookup.line(TILE_COMMITS + 3, 1).expect("placed");
        assert_eq!((placed.id.value(), row), (5, 7));
        assert!(lookup.line(0, 0).is_none());
        assert!(lookup.line(TILE_COMMITS + 3, 2).is_none());
    }

    #[test]
    fn visible_tiles_are_transmitted_once_and_scrolling_reuses_them() {
        let (rows, commits) = history(40);
        let avatars = Avatars::new();
        let history = History {
            rows: &rows,
            commits: &commits,
            avatars: &avatars,
        };
        let mut images = GraphImages::new(GEOMETRY, 2, 100);
        images.prepare(&history, 0..10, 1);
        let first = images.take_writes();
        assert_eq!(first.matches("a=T").count(), 1);
        wait_for_worker(&mut images);
        images.take_writes();
        images.prepare(&history, 1..11, 1);
        images.prepare(&history, 5..15, 1);
        assert_eq!(images.take_writes(), "");
        assert_eq!(images.take_deletes(), "");
    }

    #[test]
    fn neighbour_tiles_are_rendered_in_the_background() {
        let (rows, commits) = history(70);
        let avatars = Avatars::new();
        let history = History {
            rows: &rows,
            commits: &commits,
            avatars: &avatars,
        };
        let mut images = GraphImages::new(GEOMETRY, 2, 100);
        images.prepare(&history, 0..10, 1);
        wait_for_worker(&mut images);
        assert!(images.lookup().tiles.contains_key(&1));
    }

    #[test]
    fn an_arriving_avatar_replaces_the_tile_and_frees_the_old_one() {
        let (rows, commits) = history(10);
        let mut avatars = Avatars::new();
        let mut images = GraphImages::new(GEOMETRY, 2, 100);
        images.prepare(
            &History {
                rows: &rows,
                commits: &commits,
                avatars: &avatars,
            },
            0..10,
            1,
        );
        let before = images.lookup().tiles[&0].id;
        images.take_writes();
        avatars.insert(
            "ada@example.com".to_string(),
            Arc::new(RgbaImage::new(8, 8)),
        );
        images.prepare(
            &History {
                rows: &rows,
                commits: &commits,
                avatars: &avatars,
            },
            0..10,
            1,
        );
        wait_for_worker(&mut images);
        assert_ne!(images.lookup().tiles[&0].id, before);
        assert_eq!(images.take_deletes(), kitty::delete(before));
    }

    #[test]
    fn a_tile_that_gained_commits_is_redrawn_when_visible() {
        let (rows, commits) = history(40);
        let avatars = Avatars::new();
        let mut images = GraphImages::new(GEOMETRY, 2, 100);
        let partial = History {
            rows: &rows[..10],
            commits: &commits[..10],
            avatars: &avatars,
        };
        images.prepare(&partial, 0..10, 1);
        images.take_writes();
        let full = History {
            rows: &rows,
            commits: &commits,
            avatars: &avatars,
        };
        images.prepare(&full, 0..10, 1);
        assert!(
            images
                .take_writes()
                .contains(&format!("r={}", TILE_COMMITS * 2))
        );
    }

    #[test]
    fn a_background_tile_drawn_for_an_old_lane_count_is_dropped() {
        let (rows, commits) = history(40);
        let avatars = Avatars::new();
        let history = History {
            rows: &rows,
            commits: &commits,
            avatars: &avatars,
        };
        let mut images = GraphImages::new(GEOMETRY, 2, 100);
        images.prepare(&history, 0..10, 1);
        images.wanted_lanes.insert(1, 7);
        wait_for_worker(&mut images);
        assert!(!images.lookup().tiles.contains_key(&1));
    }

    #[test]
    fn far_tiles_are_evicted() {
        let (rows, commits) = history(TILE_COMMITS * 20);
        let avatars = Avatars::new();
        let history = History {
            rows: &rows,
            commits: &commits,
            avatars: &avatars,
        };
        let mut images = GraphImages::new(GEOMETRY, 2, 100);
        for tile in 0..20 {
            let start = tile * TILE_COMMITS;
            images.prepare(&history, start..start + 5, 1);
            wait_for_worker(&mut images);
        }
        assert!(images.lookup().tiles.len() <= KEPT_TILES);
        assert!(!images.take_deletes().is_empty());
    }
}
