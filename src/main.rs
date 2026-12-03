use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use image::DynamicImage;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind, KeyboardEnhancementFlags,
    MouseButton, MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::layout::Size;
use ratatui_image::Resize;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::Protocol;

use kraken::avatars::AvatarStore;
use kraken::avatars::cache::Cache;
use kraken::avatars::resolve::Forge;
use kraken::detail_loader::DetailLoader;
use kraken::git::{
    CheckoutPlan, Commit, CommitStream, Head, RebaseOutcome, RefKind, Repo, abort_rebase,
    changed_files, commits_dropped_by_reset, commits_leaving, plan_checkout, read_refs,
    rebase_in_progress, rebase_onto, reset_mode_question, reset_question, reset_to, run_checkout,
    stream,
};
use kraken::render::icons::{Logo, draw_logo};
use kraken::render::kitty::base64;
use kraken::render::palette::PALETTE;
use kraken::render::pixels::Geometry;
use kraken::render::tiles::{Avatars, GraphImages, History};
use kraken::sync::{SyncCommand, SyncEvent, SyncWorker};
use kraken::ui::keys::{InputMode, action_for};
use kraken::ui::state::{Action, App, Confirmation, Effect, Focus, PendingAction, Reselect, Tone};
use kraken::ui::view::{
    GraphWidget, LABEL_INK, LOGO_CELLS, RefLogos, ViewContext, draw, graph_area, help_max_scroll,
    in_panel, page_rows, panel_fits, row_at, visible_rows,
};

const USAGE: &str = "kraken: a GitKraken-style git graph in the terminal

Usage:
  kraken            repository of the current directory
  kraken <path>     another repository
  kraken --text     force the Unicode graph, no images
  kraken --version  print the version

Press ? inside kraken to see every key.";
const BATCH_SIZE: usize = 500;
const SYNC_POLL: Duration = Duration::from_secs(2);
const FETCH_INTERVAL: Duration = Duration::from_secs(60);
const TALL_ROW_LINES: u16 = 2;
const WHEEL_STEP: usize = 3;
const BUSY_POLL: Duration = Duration::from_millis(16);
const IDLE_POLL: Duration = Duration::from_millis(100);
const PREFETCH_STEPS: [isize; 6] = [1, -1, 2, 3, -2, 4];
const SPIN_EVERY: Duration = Duration::from_millis(100);
const NOTE_LIFETIME: Duration = Duration::from_secs(5);
const ERROR_LIFETIME: Duration = Duration::from_secs(10);
const BEGIN_SYNC: &str = "\x1b[?2026h";
const END_SYNC: &str = "\x1b[?2026l";
const GITHUB_ICON: &str = "\u{f09b}";
const GITLAB_ICON: &str = "\u{f296}";
const GIT_ICON: &str = "\u{f1d3}";

enum Loaded {
    Batch(Vec<Commit>),
    Done,
    Failed(String),
}

struct Options {
    path: PathBuf,
    text_only: bool,
}

fn parse_options() -> Options {
    let mut options = Options {
        path: PathBuf::from("."),
        text_only: false,
    };
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--text" => options.text_only = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("kraken {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            path => options.path = PathBuf::from(path),
        }
    }
    options
}

fn main() {
    let options = parse_options();
    let repo = match Repo::discover(&options.path) {
        Ok(repo) => repo,
        Err(error) => {
            eprintln!("kraken: {error:#}");
            std::process::exit(1);
        }
    };
    if let Err(error) = run(repo, options) {
        eprintln!("kraken: {error:#}");
        std::process::exit(1);
    }
}

fn run(repo: Repo, options: Options) -> Result<()> {
    let refs = read_refs(&repo)?;
    let remote_url = repo
        .run(&["remote", "get-url", "origin"])
        .unwrap_or_default();
    let remote_icon = remote_icon(&remote_url);
    let forge = forge_for(&remote_url);
    let picker = if options.text_only {
        None
    } else {
        Picker::from_query_stdio().ok()
    };
    let picker = picker.filter(|picker| picker.protocol_type() == ProtocolType::Kitty);
    let repo_name = repo
        .root
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();

    let loaded = spawn_loader(&repo)?;
    let avatars = picker.as_ref().map(|_| {
        AvatarStore::start(
            repo.root.clone(),
            forge,
            Cache {
                dir: Cache::default_dir(),
            },
        )
    });

    let mut terminal = open_terminal();
    let result = event_loop(
        &mut terminal,
        repo,
        refs,
        loaded,
        picker,
        avatars,
        &remote_icon,
        remote_logo(&remote_url),
        &repo_name,
    );
    close_terminal();
    result
}

fn open_terminal() -> DefaultTerminal {
    let terminal = ratatui::init();
    let _ = execute!(
        std::io::stdout(),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES),
        EnableMouseCapture
    );
    terminal
}

fn close_terminal() {
    let _ = execute!(
        std::io::stdout(),
        DisableMouseCapture,
        PopKeyboardEnhancementFlags
    );
    ratatui::restore();
}

fn remote_icon(remote_url: &str) -> String {
    if remote_url.contains("github") {
        return GITHUB_ICON.to_string();
    }
    if remote_url.contains("gitlab") {
        return GITLAB_ICON.to_string();
    }
    GIT_ICON.to_string()
}

fn remote_logo(remote_url: &str) -> Logo {
    if remote_url.contains("github") {
        return Logo::Github;
    }
    if remote_url.contains("gitlab") {
        return Logo::Gitlab;
    }
    Logo::Git
}

fn ref_logos(picker: &Picker, remote: Logo) -> Option<RefLogos> {
    let font = picker.font_size();
    let width = font.width as u32 * LOGO_CELLS as u32;
    let height = font.height as u32;
    let protocols = |logo: Logo| {
        PALETTE
            .iter()
            .map(|color| {
                picker.new_protocol(
                    DynamicImage::ImageRgba8(draw_logo(logo, width, height, *color, LABEL_INK)),
                    Size::new(LOGO_CELLS, 1),
                    Resize::Fit(None),
                )
            })
            .collect::<Result<Vec<Protocol>, _>>()
            .ok()
    };
    Some(RefLogos {
        local: protocols(Logo::Laptop)?,
        remote: protocols(remote)?,
    })
}

fn forge_for(remote_url: &str) -> Forge {
    if let Some((owner, repo)) = github_repository(remote_url) {
        return Forge::Github { owner, repo };
    }
    if remote_url.contains("gitlab") {
        return Forge::Gitlab;
    }
    Forge::Other
}

fn github_repository(remote_url: &str) -> Option<(String, String)> {
    let path = remote_url.trim().split("github.com").nth(1)?;
    let path = path.trim_start_matches([':', '/']).trim_end_matches(".git");
    let (owner, name) = path.split_once('/')?;
    Some((owner.to_string(), name.to_string()))
}

fn spawn_loader(repo: &Repo) -> Result<Receiver<Loaded>> {
    let mut stream = CommitStream::spawn(repo)?;
    let (sender, receiver) = channel();
    thread::spawn(move || {
        loop {
            match stream.next_batch(BATCH_SIZE) {
                Ok(batch) if batch.is_empty() => {
                    let _ = sender.send(Loaded::Done);
                    return;
                }
                Ok(batch) => {
                    if sender.send(Loaded::Batch(batch)).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    let _ = sender.send(Loaded::Failed(format!("{error:#}")));
                    return;
                }
            }
        }
    });
    Ok(receiver)
}

struct Reload {
    receiver: Receiver<Loaded>,
    commits: Vec<Commit>,
    reselect: Reselect,
}

struct Screen<'a> {
    picker: Option<Picker>,
    images: Option<GraphImages>,
    ref_logos: Option<RefLogos>,
    remote_logo: Logo,
    remote_icon: &'a str,
    repo_name: &'a str,
}

fn page_for(app: &App, size: Size) -> usize {
    page_rows(app, full_area(size))
}

fn full_area(size: Size) -> ratatui::layout::Rect {
    ratatui::layout::Rect::new(0, 0, size.width, size.height)
}

fn handle_mouse(app: &mut App, mouse: MouseEvent, size: Size) -> bool {
    if app.confirm.is_some() {
        return false;
    }
    let full = full_area(size);
    let page = page_for(app, size);
    let (column, row) = (mouse.column, mouse.row);
    let lists = app.picker.is_some() || app.help_open || app.focus == Focus::Detail;
    let wheel = match mouse.kind {
        MouseEventKind::ScrollDown if lists => Some(Action::Down),
        MouseEventKind::ScrollUp if lists => Some(Action::Up),
        MouseEventKind::ScrollDown => Some(Action::ScrollDown),
        MouseEventKind::ScrollUp => Some(Action::ScrollUp),
        _ => None,
    };
    if let Some(action) = wheel {
        for _ in 0..WHEEL_STEP {
            app.apply(action.clone(), page);
        }
        return true;
    }
    if mouse.kind != MouseEventKind::Down(MouseButton::Left)
        || app.picker.is_some()
        || app.help_open
    {
        return false;
    }
    if let Some(index) = row_at(app, full, column, row) {
        app.click(index, page);
        return true;
    }
    if app.focus != Focus::Detail && in_panel(app, full, column, row) {
        app.apply(Action::FocusNext, page);
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn event_loop(
    terminal: &mut DefaultTerminal,
    repo: Repo,
    refs: kraken::git::Refs,
    mut loaded: Receiver<Loaded>,
    picker: Option<Picker>,
    mut avatars: Option<AvatarStore>,
    remote_icon: &str,
    remote_logo: Logo,
    repo_name: &str,
) -> Result<()> {
    let mut app = App::new(refs);
    app.rebasing = rebase_in_progress(&repo);
    let sync = SyncWorker::start(repo.root.clone(), SYNC_POLL, FETCH_INTERVAL);
    let geometry = picker.as_ref().map(|picker| {
        let font = picker.font_size();
        Geometry::for_cell(
            font.width as f32,
            font.height as f32 * TALL_ROW_LINES as f32,
        )
    });
    if let Some(geometry) = geometry {
        app.lane_cells = geometry.lane_cells as u16;
        app.row_lines = TALL_ROW_LINES;
    }
    let mut screen = Screen {
        images: geometry.map(|geometry| GraphImages::new(geometry, TALL_ROW_LINES, image_seed())),
        ref_logos: picker
            .as_ref()
            .and_then(|picker| ref_logos(picker, remote_logo)),
        picker,
        remote_logo,
        remote_icon,
        repo_name,
    };
    let mut details = DetailLoader::start(repo.root.clone());
    let mut avatar_images = Avatars::new();
    let mut reload: Option<Reload> = None;
    let mut dirty = true;
    let mut fetching = false;
    let mut last_spin = Instant::now();
    let mut shown_status = (0u64, Instant::now());

    let outcome = loop {
        let size = terminal.size()?;
        let page = page_for(&app, size);
        app.panel_visible = panel_fits(size.width);
        for event in sync.events.try_iter() {
            dirty = true;
            match event {
                SyncEvent::Fetching => {
                    fetching = true;
                    app.sync_note = "fetching…".to_string();
                }
                SyncEvent::Fetched { error } => {
                    fetching = false;
                    app.sync_note = match error {
                        None => format!("fetched {}", chrono::Local::now().format("%H:%M")),
                        Some(error) => format!("fetch failed: {error}"),
                    };
                }
                SyncEvent::Pushing { force } => app.sync_note = format!("{}…", push_verb(force)),
                SyncEvent::Pushed { force, error } => {
                    match error {
                        None => app.succeed(format!(
                            "{} {}",
                            push_done(force),
                            current_branch_label(&app)
                        )),
                        Some(error) => app.fail(format!("{} failed: {error}", push_verb(force))),
                    }
                    app.sync_note.clear();
                }
                SyncEvent::Console(event) => app.console_event(event),
                SyncEvent::Changed => {
                    begin_reload(
                        &repo,
                        &mut app,
                        &mut loaded,
                        &mut reload,
                        Reselect::SameCommit,
                    )?;
                }
            }
        }
        for message in loaded.try_iter() {
            dirty = true;
            match message {
                Loaded::Batch(batch) => {
                    app.add_commits(batch, page);
                }
                Loaded::Done => {
                    app.finish_loading();
                    app.resolve_pending(page);
                }
                Loaded::Failed(error) => {
                    app.finish_loading();
                    app.fail(error);
                }
            }
        }
        if let Some(finished) = poll_reload(&mut reload, &mut app) {
            dirty = true;
            if let Some(commits) = finished {
                let reselect = reload
                    .take()
                    .map_or(Reselect::SameCommit, |reload| reload.reselect);
                app.replace_history(commits, reselect, page);
                if let Some(images) = screen.images.as_mut() {
                    images.forget_history();
                }
            }
        }
        let wanted = app
            .commits
            .get(app.selected)
            .map(|commit| commit.hash.clone());
        if let Some(hash) = &wanted {
            details.want(hash);
        }
        if details.in_flight() == 0 {
            prefetch_neighbours(&mut details, &app);
        }
        let had_detail = wanted
            .as_ref()
            .is_some_and(|hash| details.get(hash).is_some());
        for (hash, error) in details.poll() {
            dirty = true;
            if Some(&hash) == wanted.as_ref() {
                app.fail(error);
            }
        }
        if !had_detail
            && wanted
                .as_ref()
                .is_some_and(|hash| details.get(hash).is_some())
        {
            dirty = true;
        }
        let file_count = wanted
            .as_ref()
            .and_then(|hash| details.get(hash))
            .map_or(0, |detail| detail.files.len());
        if file_count != app.file_count {
            app.file_count = file_count;
            dirty = true;
        }
        if let Some(store) = avatars.as_mut() {
            for (email, image) in store.poll() {
                avatar_images.insert(email, Arc::new(image));
                dirty = true;
            }
        }
        if let Some(images) = screen.images.as_mut() {
            dirty |= images.poll();
        }
        app.busy = fetching || !app.loading_done || reload.is_some();
        if app.busy && last_spin.elapsed() >= SPIN_EVERY {
            app.spinner = app.spinner.wrapping_add(1);
            last_spin = Instant::now();
            dirty = true;
        }
        if app.status_serial != shown_status.0 {
            shown_status = (app.status_serial, Instant::now());
        }
        let lifetime = if app.status_tone == Tone::Error {
            ERROR_LIFETIME
        } else {
            NOTE_LIFETIME
        };
        if !app.status.is_empty() && shown_status.1.elapsed() >= lifetime {
            app.status.clear();
            dirty = true;
        }

        if dirty {
            let size = terminal.size()?;
            app.help_scroll = app.help_scroll.min(help_max_scroll(full_area(size)));
            let page = page_for(&app, size);
            app.fit_to_page(page);
            app.fit_graph(page);
            if let Some(store) = avatars.as_mut() {
                for commit in app.commits.iter().skip(app.offset).take(page) {
                    store.request(&commit.author.email, &commit.author.name, &commit.hash);
                }
            }
            render(terminal, &app, &mut screen, &details, &avatar_images)?;
            dirty = false;
        }

        let busy = app.busy
            || details.in_flight() > 0
            || screen.images.as_ref().is_some_and(GraphImages::busy);
        let timeout = if busy { BUSY_POLL } else { IDLE_POLL };
        if !event::poll(timeout)? {
            continue;
        }
        let mut quit = false;
        let mut deferred = None;
        loop {
            let event = event::read()?;
            match &event {
                Event::Mouse(mouse) => dirty |= handle_mouse(&mut app, *mouse, terminal.size()?),
                _ => dirty = true,
            }
            if let Event::Key(key) = event
                && key.kind == KeyEventKind::Press
            {
                let page = page_for(&app, terminal.size()?);
                let step = handle_key(terminal, &repo, &mut app, &mut screen, &sync, key, page)?;
                match step {
                    Step::Quit => {
                        quit = true;
                        break;
                    }
                    Step::Reload(reselect) => {
                        begin_reload(&repo, &mut app, &mut loaded, &mut reload, reselect)?;
                    }
                    Step::Defer(effect) => {
                        deferred = Some(effect);
                        break;
                    }
                    Step::Continue => {}
                }
            }
            if !event::poll(Duration::ZERO)? {
                break;
            }
        }
        if quit {
            break Ok(());
        }
        if let Some(effect) = deferred.take() {
            render(terminal, &app, &mut screen, &details, &avatar_images)?;
            let page = page_for(&app, terminal.size()?);
            let mut redraw = |app: &App| {
                let _ = render(terminal, app, &mut screen, &details, &avatar_images);
            };
            let step = run_deferred(&repo, &mut app, &sync, effect, page, &mut redraw);
            if let Step::Reload(reselect) = step {
                begin_reload(&repo, &mut app, &mut loaded, &mut reload, reselect)?;
            }
        }
    };
    if let Some(images) = screen.images.as_mut() {
        let cleanup = images.delete_everything();
        let _ = terminal.backend_mut().write_all(cleanup.as_bytes());
        let _ = terminal.backend_mut().flush();
    }
    outcome
}

fn prefetch_neighbours(details: &mut DetailLoader, app: &App) {
    let neighbour = PREFETCH_STEPS
        .iter()
        .filter_map(|step| app.selected.checked_add_signed(*step))
        .filter_map(|index| app.commits.get(index))
        .find(|commit| details.worth_prefetching(&commit.hash));
    if let Some(commit) = neighbour {
        details.prefetch(&commit.hash);
    }
}

fn image_seed() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    nanos ^ std::process::id().rotate_left(13)
}

fn render(
    terminal: &mut DefaultTerminal,
    app: &App,
    screen: &mut Screen,
    details: &DetailLoader,
    avatar_images: &Avatars,
) -> Result<()> {
    let area = terminal.size()?;
    let full = ratatui::layout::Rect::new(0, 0, area.width, area.height);
    let mut lookup = None;
    let mut writes = String::from(BEGIN_SYNC);
    if let Some(images) = screen.images.as_mut() {
        let target = graph_area(app, full);
        let end = (app.offset + visible_rows(app, target.height)).min(app.rows.len());
        let lane_cap = (target.width / app.lane_cells.max(1)) as usize;
        images.prepare(
            &History {
                rows: &app.rows,
                commits: &app.commits,
                avatars: avatar_images,
            },
            app.offset..end,
            lane_cap,
        );
        writes.push_str(&images.take_writes());
        lookup = Some(images.lookup());
    }
    terminal.backend_mut().write_all(writes.as_bytes())?;
    let selected_hash = app
        .commits
        .get(app.selected)
        .map(|commit| commit.hash.clone());
    terminal.draw(|frame| {
        let graph = match &lookup {
            Some(lookup) => GraphWidget::Tiles(lookup),
            None => GraphWidget::Text,
        };
        let context = ViewContext {
            graph,
            detail: selected_hash.as_ref().and_then(|hash| details.get(hash)),
            remote_icon: screen.remote_icon,
            ref_logos: screen.ref_logos.as_ref(),
            repo_name: screen.repo_name,
        };
        draw(frame, app, &context);
    })?;
    let mut closing = screen
        .images
        .as_mut()
        .map(GraphImages::take_deletes)
        .unwrap_or_default();
    closing.push_str(END_SYNC);
    terminal.backend_mut().write_all(closing.as_bytes())?;
    terminal.backend_mut().flush()?;
    Ok(())
}

enum Step {
    Continue,
    Quit,
    Reload(Reselect),
    Defer(Effect),
}

fn handle_key(
    terminal: &mut DefaultTerminal,
    repo: &Repo,
    app: &mut App,
    screen: &mut Screen,
    sync: &SyncWorker,
    key: ratatui::crossterm::event::KeyEvent,
    page: usize,
) -> Result<Step> {
    let mode = if app.confirm.is_some() {
        InputMode::Confirm
    } else if app.picker.is_some() {
        InputMode::Picker
    } else {
        InputMode::Normal
    };
    let Some(action) = action_for(key, mode) else {
        return Ok(Step::Continue);
    };
    match app.apply(action, page) {
        Effect::Quit => return Ok(Step::Quit),
        Effect::Review { hash } => {
            if let Err(message) = review_in_tuicr(terminal, &repo.root, &hash) {
                app.fail(message);
            }
            screen.reset_images();
        }
        Effect::Checkout { name } => {
            app.say(format!("checking out {name}…"));
            return Ok(Step::Defer(Effect::Checkout { name }));
        }
        Effect::Fetch => {
            app.sync_note = "fetching…".to_string();
            app.open_console("fetch");
            let _ = sync.commands.send(SyncCommand::FetchNow);
        }
        Effect::Copy { text, what } => match copy_to_clipboard(terminal, &text) {
            Ok(()) => app.succeed(format!("copied the {what}: {}", short_text(&text))),
            Err(error) => app.fail(format!("cannot copy: {error}")),
        },
        Effect::Push => {
            app.sync_note = format!("{}…", push_verb(false));
            app.open_console("push");
            let _ = sync.commands.send(SyncCommand::Push { force: false });
        }
        Effect::Confirmed(PendingAction::ForcePush) => {
            app.sync_note = format!("{}…", push_verb(true));
            app.open_console("force push");
            let _ = sync.commands.send(SyncCommand::Push { force: true });
        }
        Effect::Request(action) => ask_confirmation(repo, app, action),
        Effect::Confirmed(action) => {
            app.say(match &action {
                PendingAction::Reset { .. } => "resetting…".to_string(),
                PendingAction::Rebase { onto } => format!("rebasing onto {}…", short(onto)),
                PendingAction::Checkout(name) => format!("checking out {name}…"),
                PendingAction::ForcePush => format!("{}…", push_verb(true)),
            });
            return Ok(Step::Defer(Effect::Confirmed(action)));
        }
        Effect::AbortRebase => {
            app.say("aborting the rebase…");
            return Ok(Step::Defer(Effect::AbortRebase));
        }
        _ => {}
    }
    Ok(Step::Continue)
}

fn watched<T: Send>(
    app: &mut App,
    redraw: &mut dyn FnMut(&App),
    operation: impl FnOnce() -> T + Send,
) -> T {
    let (sender, events) = channel();
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            stream(
                move |event| {
                    let _ = sender.send(event);
                },
                operation,
            )
        });
        for event in events {
            app.console_event(event);
            redraw(app);
        }
        match worker.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

fn run_deferred(
    repo: &Repo,
    app: &mut App,
    sync: &SyncWorker,
    effect: Effect,
    page: usize,
    redraw: &mut dyn FnMut(&App),
) -> Step {
    let step = match effect {
        Effect::Checkout { name } => {
            checkout(repo, app, &name, false, page, redraw);
            if app.confirm.is_some() {
                app.status.clear();
            }
            Step::Continue
        }
        Effect::Confirmed(PendingAction::Checkout(name)) => {
            checkout(repo, app, &name, true, page, redraw);
            Step::Continue
        }
        Effect::Confirmed(action) => {
            app.open_console(match action {
                PendingAction::Rebase { .. } => "rebase",
                _ => "reset",
            });
            match watched(app, redraw, || rewrite_history(repo, &action)) {
                Ok(message) => app.succeed(message),
                Err(error) => app.fail(first_line(&format!("{error:#}"))),
            }
            app.rebasing = rebase_in_progress(repo);
            Step::Reload(Reselect::Head)
        }
        Effect::AbortRebase => {
            app.open_console("abort rebase");
            match watched(app, redraw, || abort_rebase(repo)) {
                Ok(()) => app.succeed("rebase aborted"),
                Err(error) => app.fail(first_line(&format!("{error:#}"))),
            }
            Step::Reload(Reselect::Head)
        }
        _ => Step::Continue,
    };
    let _ = sync.commands.send(SyncCommand::Rebaseline);
    step
}

impl Screen<'_> {
    fn reset_images(&mut self) {
        if let Some(images) = self.images.as_mut() {
            images.forget_history();
        }
        self.ref_logos = self
            .picker
            .as_ref()
            .and_then(|picker| ref_logos(picker, self.remote_logo));
    }
}

fn begin_reload(
    repo: &Repo,
    app: &mut App,
    loaded: &mut Receiver<Loaded>,
    reload: &mut Option<Reload>,
    reselect: Reselect,
) -> Result<()> {
    let reselect = match reload.as_ref() {
        Some(pending) if pending.reselect == Reselect::Head => Reselect::Head,
        _ => reselect,
    };
    *loaded = channel().1;
    *reload = Some(start_reload(repo, app, reselect)?);
    Ok(())
}

fn start_reload(repo: &Repo, app: &mut App, reselect: Reselect) -> Result<Reload> {
    app.rebasing = rebase_in_progress(repo);
    if let Ok(refs) = read_refs(repo) {
        app.set_refs(refs);
    }
    Ok(Reload {
        receiver: spawn_loader(repo)?,
        commits: Vec::new(),
        reselect,
    })
}

fn poll_reload(reload: &mut Option<Reload>, app: &mut App) -> Option<Option<Vec<Commit>>> {
    let pending = reload.as_mut()?;
    let mut progressed = false;
    for message in pending.receiver.try_iter() {
        progressed = true;
        match message {
            Loaded::Batch(batch) => pending.commits.extend(batch),
            Loaded::Done => return Some(Some(std::mem::take(&mut pending.commits))),
            Loaded::Failed(error) => {
                app.fail(error);
                *reload = None;
                return Some(None);
            }
        }
    }
    progressed.then_some(None)
}

fn current_branch_label(app: &App) -> String {
    match &app.refs.head {
        Head::Branch(name) => name.clone(),
        Head::Detached(_) => "HEAD (detached)".to_string(),
    }
}

fn push_verb(force: bool) -> &'static str {
    if force { "force pushing" } else { "pushing" }
}

fn push_done(force: bool) -> &'static str {
    if force { "force pushed" } else { "pushed" }
}

fn short(target: &str) -> String {
    let is_hash = target.len() == 40
        && target
            .chars()
            .all(|character| character.is_ascii_hexdigit());
    if is_hash {
        target.chars().take(7).collect()
    } else {
        target.to_string()
    }
}

fn ask_confirmation(repo: &Repo, app: &mut App, action: PendingAction) {
    let branch = current_branch_label(app);
    let message = match &action {
        PendingAction::Reset { mode, hash } => {
            let counts =
                commits_leaving(repo, hash).and_then(|leaving| Ok((leaving, changed_files(repo)?)));
            match counts {
                Ok((leaving, changed)) => {
                    reset_mode_question(*mode, &branch, &short(hash), leaving, changed)
                }
                Err(error) => {
                    app.fail(first_line(&format!("{error:#}")));
                    return;
                }
            }
        }
        PendingAction::Rebase { onto } => format!("Rebase {branch} onto {}?", short(onto)),
        PendingAction::ForcePush => {
            format!("Force push {branch}? It overwrites the remote branch (--force-with-lease).")
        }
        PendingAction::Checkout(_) => return,
    };
    app.confirm = Some(Confirmation { message, action });
}

fn rewrite_history(repo: &Repo, action: &PendingAction) -> Result<String> {
    match action {
        PendingAction::Reset { mode, hash } => reset_to(repo, *mode, hash),
        PendingAction::Rebase { onto } => match rebase_onto(repo, onto)? {
            RebaseOutcome::Done => Ok(format!("rebased onto {}", short(onto))),
            RebaseOutcome::Conflict => Ok("rebase stopped on conflicts".to_string()),
        },
        PendingAction::Checkout(_) | PendingAction::ForcePush => Ok(String::new()),
    }
}

fn checkout(
    repo: &Repo,
    app: &mut App,
    name: &str,
    confirmed: bool,
    page: usize,
    redraw: &mut dyn FnMut(&App),
) {
    let Some(chosen) = app
        .refs
        .refs
        .iter()
        .find(|reference| reference.name == name && reference.kind != RefKind::Tag)
        .cloned()
    else {
        app.fail(format!("{name} is not a branch"));
        return;
    };
    let plan = plan_checkout(&app.refs, &chosen);
    if let (CheckoutPlan::Reset { local, remote, .. }, false) = (&plan, confirmed) {
        match commits_dropped_by_reset(repo, local, remote) {
            Ok(dropped) => {
                app.confirm = Some(Confirmation {
                    message: reset_question(local, remote, dropped),
                    action: PendingAction::Checkout(name.to_string()),
                });
            }
            Err(error) => app.fail(first_line(&format!("{error:#}"))),
        }
        return;
    }
    app.open_console("check out");
    let succeeded = match watched(app, redraw, || run_checkout(repo, &plan)) {
        Ok(message) => {
            app.succeed(message);
            true
        }
        Err(error) => {
            app.fail(first_line(&format!("{error:#}")));
            false
        }
    };
    match read_refs(repo) {
        Ok(refs) => app.set_refs(refs),
        Err(error) => app.fail(first_line(&format!("{error:#}"))),
    }
    if succeeded {
        app.focus_head(page);
    }
}

fn copy_to_clipboard(terminal: &mut DefaultTerminal, text: &str) -> Result<()> {
    let sequence = format!("\x1b]52;c;{}\x07", base64(text.as_bytes()));
    terminal.backend_mut().write_all(sequence.as_bytes())?;
    terminal.backend_mut().flush()?;
    if std::env::var_os("SSH_TTY").is_none() && cfg!(target_os = "macos") {
        let _ = pipe_to("pbcopy", text);
    }
    Ok(())
}

fn pipe_to(program: &str, text: &str) -> std::io::Result<()> {
    let mut child = std::process::Command::new(program)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    child.wait().map(|_| ())
}

fn short_text(text: &str) -> String {
    let is_hash = text.len() == 40 && text.chars().all(|character| character.is_ascii_hexdigit());
    if is_hash {
        return text.chars().take(7).collect();
    }
    kraken::ui::view::truncate(text, 48)
}

fn first_line(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(text)
        .to_string()
}

fn tuicr_arguments(hash: &str) -> Vec<String> {
    vec![
        "--no-update-check".to_string(),
        "-r".to_string(),
        hash.to_string(),
    ]
}

fn review_in_tuicr(
    terminal: &mut DefaultTerminal,
    repo_root: &std::path::Path,
    hash: &str,
) -> Result<(), String> {
    close_terminal();
    let status = std::process::Command::new("tuicr")
        .args(tuicr_arguments(hash))
        .current_dir(repo_root)
        .status();
    *terminal = open_terminal();
    let _ = terminal.clear();
    match status {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err("tuicr is not installed: see https://github.com/agavra/tuicr".to_string())
        }
        Err(error) => Err(format!("cannot run tuicr: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_repository_is_read_from_ssh_and_https_remotes() {
        assert_eq!(
            github_repository("git@github.com:octocat/hello.git"),
            Some(("octocat".into(), "hello".into()))
        );
        assert_eq!(
            github_repository("https://github.com/example-org/example-app.git\n"),
            Some(("example-org".into(), "example-app".into()))
        );
        assert_eq!(
            github_repository("git@gitlab.example.net:team/app.git"),
            None
        );
    }

    #[test]
    fn tuicr_reviews_the_whole_commit() {
        assert_eq!(
            tuicr_arguments("abc"),
            vec!["--no-update-check", "-r", "abc"]
        );
    }

    #[test]
    fn forge_follows_the_origin_host() {
        assert_eq!(
            forge_for("git@github.com:octocat/hello.git"),
            Forge::Github {
                owner: "octocat".into(),
                repo: "hello".into()
            }
        );
        assert_eq!(
            forge_for("git@gitlab.example.net:team/app.git"),
            Forge::Gitlab
        );
        assert_eq!(forge_for("https://bitbucket.org/a/b.git"), Forge::Other);
    }

    #[test]
    fn remote_icon_follows_the_host() {
        assert_eq!(remote_icon("git@github.com:a/b.git"), GITHUB_ICON);
        assert_eq!(remote_icon("git@gitlab.example.net:a/b.git"), GITLAB_ICON);
        assert_eq!(remote_icon(""), GIT_ICON);
    }

    #[test]
    fn remote_logo_follows_the_host() {
        assert_eq!(remote_logo("git@github.com:a/b.git"), Logo::Github);
        assert_eq!(remote_logo("git@gitlab.example.net:a/b.git"), Logo::Gitlab);
        assert_eq!(remote_logo(""), Logo::Git);
    }
}
