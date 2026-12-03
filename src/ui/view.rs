use chrono::{Local, TimeZone};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui_image::Image;
use ratatui_image::protocol::Protocol;

use super::finder::EntryKind;
use super::state::{App, Console, Focus, PickerPurpose, Tone};
use crate::git::{Commit, Detail, Head, Ref, RefBadge, RefKind, ref_badges};
use crate::render::kitty::place_row;
use crate::render::palette::rgb;
use crate::render::text::{render_continuation, render_row};
use crate::render::tiles::TileLookup;

pub enum GraphWidget<'a> {
    Tiles(&'a TileLookup),
    Text,
}

pub struct ViewContext<'a> {
    pub graph: GraphWidget<'a>,
    pub detail: Option<&'a Detail>,
    pub remote_icon: &'a str,
    pub ref_logos: Option<&'a RefLogos>,
    pub repo_name: &'a str,
}

pub struct RefLogos {
    pub local: Vec<Protocol>,
    pub remote: Vec<Protocol>,
}

impl RefLogos {
    fn get(&self, mark: Mark, color: usize) -> Option<&Protocol> {
        let logos = match mark {
            Mark::Local => &self.local,
            Mark::Remote => &self.remote,
        };
        logos.get(color % logos.len().max(1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Local,
    Remote,
}

struct RefLabel {
    line: Line<'static>,
    marks: Vec<(u16, Mark)>,
}

pub const LOGO_CELLS: u16 = 2;
pub const LABEL_INK: (u8, u8, u8) = (16, 18, 26);
pub const GRAPH_MAX_SHARE: f32 = 0.4;
pub const DETAIL_MIN_WIDTH: u16 = 120;
const REF_COLUMN_MIN: u16 = 22;
const REF_COLUMN_MAX: u16 = 50;
const REF_COLUMN_MAX_SHARE: f32 = 0.3;
const REF_LABEL_DECORATION: usize = 9;
const GRAPH_MIN_SHARE: f32 = 0.18;
const LOCAL_ICON: &str = "\u{f109}";
const DATE_COLUMN: u16 = 6;
const GRAPH_TITLE_WIDTH: u16 = 6;
const TAG_ICON: &str = "\u{f02b}";
const HEADER: Color = Color::Rgb(130, 135, 150);
const SELECTED: Color = Color::Rgb(38, 64, 120);
const HEAD_ROW: Color = Color::Rgb(30, 64, 44);
const MATCH: Color = Color::Rgb(238, 146, 60);
const COMMIT_ICON: &str = "\u{f417}";
const BRANCH_ICON: &str = "\u{e725}";
const RESET_ICON: &str = "\u{f0e2}";
const PANEL_TEXT: Color = Color::Rgb(200, 204, 214);
const DROPDOWN: Color = Color::Rgb(34, 38, 52);
const KEY: Color = Color::Rgb(238, 146, 60);
const SUCCESS: Color = Color::Rgb(122, 196, 80);
const FAILURE: Color = Color::Rgb(236, 96, 96);
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const DROPDOWN_INDENT: u16 = 1;
const FILE_GAP: &str = "  ";
const CONFIRM_MIN_WIDTH: u16 = 30;
pub const COMPACT_WIDTH: u16 = 80;
const COMPACT_GRAPH_MAX_SHARE: f32 = 0.3;
const INLINE_REF_SHARE: f32 = 0.45;

pub fn graph_columns(app: &App, main_width: u16) -> u16 {
    let lanes = u16::try_from(app.graph_lanes.max(1)).unwrap_or(u16::MAX);
    let lane_cells = app.lane_cells.max(1);
    let share = if compact(main_width) {
        COMPACT_GRAPH_MAX_SHARE
    } else {
        GRAPH_MAX_SHARE
    };
    let cap = ((main_width as f32 * share) as u16 / lane_cells).max(1);
    let min_width = (main_width as f32 * GRAPH_MIN_SHARE) as u16;
    (lanes.min(cap) * lane_cells).max(min_width)
}

pub fn ref_column(app: &App, main_width: u16) -> u16 {
    if compact(main_width) {
        return 0;
    }
    let longest = app
        .refs
        .refs
        .iter()
        .map(|reference| reference.short_name().chars().count() + REF_LABEL_DECORATION)
        .max()
        .unwrap_or(0);
    let cap =
        ((main_width as f32 * REF_COLUMN_MAX_SHARE) as u16).clamp(REF_COLUMN_MIN, REF_COLUMN_MAX);
    u16::try_from(longest)
        .unwrap_or(u16::MAX)
        .clamp(REF_COLUMN_MIN, cap)
}

pub fn compact(width: u16) -> bool {
    width < COMPACT_WIDTH
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelPlace {
    Side,
    Bottom,
    Full,
}

pub struct Areas {
    pub header: Rect,
    pub main: Rect,
    pub panel: Option<(Rect, PanelPlace)>,
    pub status: Rect,
}

pub fn panel_place(app: &App, width: u16, body_height: u16) -> Option<PanelPlace> {
    if panel_fits(width) {
        return app.show_detail.then_some(PanelPlace::Side);
    }
    if app.focus == Focus::Detail {
        return Some(PanelPlace::Full);
    }
    (app.show_detail && body_height >= STACKED_MIN_HEIGHT).then_some(PanelPlace::Bottom)
}

pub fn areas(app: &App, full: Rect) -> Areas {
    let [header, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(2),
    ])
    .areas(full);
    let (main, panel) = match panel_place(app, full.width, body.height) {
        None => (body, None),
        Some(PanelPlace::Side) => {
            let [main, panel] = Layout::horizontal([
                Constraint::Percentage(100 - PANEL_SHARE),
                Constraint::Percentage(PANEL_SHARE),
            ])
            .areas(body);
            (main, Some((panel, PanelPlace::Side)))
        }
        Some(PanelPlace::Bottom) => {
            let height = (body.height / BOTTOM_PANEL_DIVISOR).max(BOTTOM_PANEL_MIN);
            let [main, panel] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(height)]).areas(body);
            (main, Some((panel, PanelPlace::Bottom)))
        }
        Some(PanelPlace::Full) => (Rect { height: 0, ..body }, Some((body, PanelPlace::Full))),
    };
    Areas {
        header,
        main,
        panel,
        status,
    }
}

const PANEL_SHARE: u16 = 25;
const STACKED_MIN_HEIGHT: u16 = 24;
const BOTTOM_PANEL_DIVISOR: u16 = 3;
const BOTTOM_PANEL_MIN: u16 = 8;

pub fn panel_fits(width: u16) -> bool {
    width >= DETAIL_MIN_WIDTH
}

pub fn visible_rows(app: &App, height: u16) -> usize {
    let fitting = usize::from(height / app.row_height());
    fitting.min(app.commits.len().saturating_sub(app.offset))
}

pub fn page_rows(app: &App, full: Rect) -> usize {
    let layout = areas(app, full);
    let height = match layout.panel {
        Some((panel, PanelPlace::Full)) => panel.height,
        _ => layout.main.height,
    };
    usize::from(height / app.row_height())
}

pub fn row_at(app: &App, full: Rect, column: u16, row: u16) -> Option<usize> {
    let main = areas(app, full).main;
    let inside = column >= main.x && column < main.right() && row >= main.y && row < main.bottom();
    if !inside {
        return None;
    }
    let index = app.offset + usize::from((row - main.y) / app.row_height());
    (index < app.commits.len()).then_some(index)
}

pub fn in_panel(app: &App, full: Rect, column: u16, row: u16) -> bool {
    areas(app, full).panel.is_some_and(|(panel, _)| {
        column >= panel.x && column < panel.right() && row >= panel.y && row < panel.bottom()
    })
}

pub fn graph_area(app: &App, full: Rect) -> Rect {
    let main = areas(app, full).main;
    let width = graph_columns(app, main.width);
    Rect {
        x: main.x + ref_column(app, main.width),
        y: main.y,
        width,
        height: main.height,
    }
}

pub fn draw(frame: &mut Frame, app: &App, context: &ViewContext) {
    let Areas {
        header,
        main,
        panel,
        status,
    } = areas(app, frame.area());
    let graph_width = graph_columns(app, main.width).max(GRAPH_TITLE_WIDTH);
    let [refs_area, graph, message_area, date_area] = Layout::horizontal([
        Constraint::Length(ref_column(app, main.width)),
        Constraint::Length(graph_width),
        Constraint::Min(10),
        Constraint::Length(DATE_COLUMN),
    ])
    .areas(main);
    if main.height > 0 {
        draw_header(frame, header, [refs_area, graph, message_area, date_area]);
    }
    draw_rows(
        frame,
        app,
        context,
        main,
        [refs_area, graph, message_area, date_area],
    );
    if let Some((panel, place)) = panel {
        draw_panel(frame, app, context.detail, panel, place);
    }
    draw_status(
        frame,
        app,
        context,
        Rect {
            height: 1,
            ..status
        },
    );
    draw_hints(
        frame,
        app,
        Rect {
            y: status.y + 1,
            height: 1,
            ..status
        },
    );
    if app.picker.is_some() {
        draw_picker(frame, app, frame.area(), context.remote_icon);
    }
    if app.help_open {
        draw_help(frame, frame.area(), app.help_scroll);
    }
    if let Some(confirmation) = &app.confirm {
        draw_confirmation(frame, &confirmation.message, frame.area());
    }
}

fn draw_confirmation(frame: &mut Frame, message: &str, full: Rect) {
    let width = (message.chars().count() as u16 + 6)
        .max(CONFIRM_MIN_WIDTH)
        .min(full.width);
    let text_width = usize::from(width.saturating_sub(2)).max(1);
    let message_lines = (message.chars().count() + 1).div_ceil(text_width) as u16;
    let height = (message_lines + 3).min(full.height);
    let area = Rect {
        x: full.x + (full.width - width) / 2,
        y: full.y + full.height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Confirm ")
        .border_style(Style::default().fg(Color::Rgb(232, 200, 72)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines = vec![
        Line::from(Span::styled(
            format!(" {message}"),
            Style::default().fg(Color::White),
        )),
        Line::from(Span::styled(" [Y/n]", Style::default().fg(HEADER))),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_header(frame: &mut Frame, header: Rect, columns: [Rect; 4]) {
    let style = Style::default().fg(HEADER).add_modifier(Modifier::BOLD);
    let message_title = if columns[0].width == 0 {
        "BRANCH · MESSAGE"
    } else {
        "COMMIT MESSAGE"
    };
    for (column, title) in columns
        .iter()
        .zip(["BRANCH / TAG", "GRAPH", message_title, "DATE"])
    {
        let area = Rect {
            y: header.y,
            height: 1,
            ..*column
        };
        frame.render_widget(Paragraph::new(Span::styled(title, style)), area);
    }
}

fn draw_rows(frame: &mut Frame, app: &App, context: &ViewContext, main: Rect, columns: [Rect; 4]) {
    let [refs_area, graph, message_area, date_area] = columns;
    let visible = visible_rows(app, main.height);
    let tall = app.row_lines > 1;
    let head = app.head_hash();
    let height = app.row_height();
    for (position, index) in (app.offset..app.offset + visible).enumerate() {
        let Some(commit) = app.commits.get(index) else {
            break;
        };
        let y = main.y + position as u16 * height;
        let background = if index == app.selected {
            Some(SELECTED)
        } else if head.as_deref() == Some(commit.hash.as_str()) {
            Some(HEAD_ROW)
        } else {
            None
        };
        if let Some(background) = background {
            let highlight = Rect {
                x: main.x,
                y,
                width: main.width,
                height,
            };
            frame.render_widget(
                Block::default().style(Style::default().bg(background)),
                highlight,
            );
        }
        let row_style = background.map_or(Style::default(), |background| {
            Style::default().bg(background)
        });
        let color_index = app.rows[index].color;
        let lane_color = lane_color(color_index);
        let inline = refs_area.width == 0;
        let (label_room, label_lines) = if inline {
            (inline_ref_width(message_area), 1)
        } else {
            (refs_area.width as usize, height as usize)
        };
        let mut message_indent = 0;
        for (line_offset, label) in
            ref_lines(app, index, label_lines, label_room, color_index, context)
                .into_iter()
                .enumerate()
        {
            let label_area = if inline {
                let width = u16::try_from(label.line.width()).unwrap_or(u16::MAX);
                message_indent = width + 1;
                Rect {
                    x: message_area.x + 1,
                    width: width.min(message_area.width.saturating_sub(1)),
                    ..cell(message_area, y)
                }
            } else {
                cell(refs_area, y + line_offset as u16)
            };
            frame.render_widget(Paragraph::new(label.line), label_area);
            draw_logos(frame, context, &label.marks, color_index, label_area);
        }
        if let GraphWidget::Tiles(lookup) = context.graph {
            let image_area = Rect {
                width: graph_columns(app, main.width).min(graph.width),
                ..graph
            };
            for line in 0..height {
                if let Some((placed, image_row)) = lookup.line(index, line) {
                    place_row(
                        frame.buffer_mut(),
                        image_area,
                        y + line,
                        placed.id,
                        image_row,
                        placed.cols,
                    );
                }
            }
        }
        if let GraphWidget::Text = context.graph {
            let text = render_row(&app.rows[index]);
            frame.render_widget(
                Paragraph::new(Span::styled(text, row_style.fg(lane_color))),
                cell(graph, y),
            );
            let continuation = render_continuation(&app.rows[index]);
            for line_offset in 1..height {
                frame.render_widget(
                    Paragraph::new(Span::styled(continuation.clone(), row_style.fg(lane_color))),
                    cell(graph, y + line_offset),
                );
            }
        }
        let message_style = if app.rows[index].merge {
            row_style.fg(HEADER)
        } else {
            row_style.fg(PANEL_TEXT)
        };
        let subject_area = Rect {
            x: message_area.x + message_indent,
            width: message_area.width.saturating_sub(message_indent),
            ..cell(message_area, y)
        };
        frame.render_widget(
            Paragraph::new(Span::styled(format!(" {}", commit.subject), message_style)),
            subject_area,
        );
        frame.render_widget(
            Paragraph::new(Span::styled(
                short_date(commit.author.time),
                row_style.fg(HEADER),
            ))
            .right_aligned(),
            cell(date_area, y),
        );
        if tall {
            let hash: String = commit.hash.chars().take(7).collect();
            let byline = format!(" {} · {hash}", commit.author.name);
            frame.render_widget(
                Paragraph::new(Span::styled(byline, row_style.fg(HEADER))),
                cell(message_area, y + 1),
            );
            frame.render_widget(
                Paragraph::new(Span::styled(
                    short_time(commit.author.time),
                    row_style.fg(HEADER),
                ))
                .right_aligned(),
                cell(date_area, y + 1),
            );
        }
    }
    let dropdown_column = if refs_area.width == 0 {
        Rect {
            x: message_area.x + 1,
            width: u16::try_from(inline_ref_width(message_area)).unwrap_or(0),
            ..message_area
        }
    } else {
        refs_area
    };
    draw_ref_dropdown(frame, app, context, main, dropdown_column, visible);
}

fn inline_ref_width(message_area: Rect) -> usize {
    (message_area.width as f32 * INLINE_REF_SHARE) as usize
}

fn ref_room(refs_area: Rect, row_height: u16) -> usize {
    if refs_area.width == 0 {
        1
    } else {
        usize::from(row_height)
    }
}

fn draw_ref_dropdown(
    frame: &mut Frame,
    app: &App,
    context: &ViewContext,
    main: Rect,
    refs_area: Rect,
    visible: usize,
) {
    let hidden = app.hidden_refs(app.selected, ref_room(refs_area, app.row_height()));
    let on_screen = app.selected >= app.offset && app.selected < app.offset + visible;
    if hidden == 0 || !on_screen {
        return;
    }
    let height = app.row_height();
    let row_top = main.y + (app.selected - app.offset) as u16 * height;
    let below = row_top + height;
    let lines = (hidden as u16).min(main.height);
    let top = if below + lines <= main.bottom() {
        below
    } else {
        row_top.saturating_sub(lines).max(main.y)
    };
    let area = Rect {
        y: top,
        height: lines,
        ..refs_area
    };
    frame.render_widget(Clear, area);
    frame.render_widget(Block::default().style(Style::default().bg(DROPDOWN)), area);
    let color_index = app.rows[app.selected].color;
    let badges = ref_badges(&ordered_refs(app, app.selected));
    let width = refs_area.width.saturating_sub(DROPDOWN_INDENT) as usize;
    for (line, badge) in badges
        .iter()
        .skip(badges.len() - hidden)
        .take(usize::from(lines))
        .enumerate()
    {
        let label = ref_label(app, badge, "", width, color_index, context);
        let label_area = Rect {
            x: refs_area.x + DROPDOWN_INDENT,
            y: top + line as u16,
            width: refs_area.width.saturating_sub(DROPDOWN_INDENT),
            height: 1,
        };
        frame.render_widget(Paragraph::new(label.line), label_area);
        draw_logos(frame, context, &label.marks, color_index, label_area);
    }
}

fn cell(column: Rect, y: u16) -> Rect {
    Rect {
        y,
        height: 1,
        ..column
    }
}

fn lane_color(color: usize) -> Color {
    let (red, green, blue) = rgb(color);
    Color::Rgb(red, green, blue)
}

fn ordered_refs(app: &App, index: usize) -> Vec<&Ref> {
    let refs = app.refs_at(index);
    let Some(primary) = pick_primary(&refs, &app.refs.head) else {
        return refs;
    };
    let mut ordered = vec![primary];
    ordered.extend(
        refs.into_iter()
            .filter(|reference| !std::ptr::eq(*reference, primary)),
    );
    ordered
}

fn draw_logos(
    frame: &mut Frame,
    context: &ViewContext,
    marks: &[(u16, Mark)],
    color: usize,
    label_area: Rect,
) {
    let Some(logos) = context.ref_logos else {
        return;
    };
    for (offset, mark) in marks
        .iter()
        .filter(|(offset, _)| offset + LOGO_CELLS <= label_area.width)
    {
        if let Some(protocol) = logos.get(*mark, color) {
            frame.render_widget(
                Image::new(protocol),
                Rect {
                    x: label_area.x + offset,
                    width: LOGO_CELLS,
                    ..label_area
                },
            );
        }
    }
}

fn ref_lines(
    app: &App,
    index: usize,
    height: usize,
    width: usize,
    color: usize,
    context: &ViewContext,
) -> Vec<RefLabel> {
    let refs = ref_badges(&ordered_refs(app, index));
    let shown = if refs.len() > height {
        height.saturating_sub(1).max(1)
    } else {
        refs.len()
    };
    refs.iter()
        .take(shown)
        .enumerate()
        .map(|(position, reference)| {
            let hidden = refs.len() - shown;
            let extra = if position + 1 == shown && hidden > 0 {
                format!(" +{hidden}")
            } else {
                String::new()
            };
            ref_label(app, reference, &extra, width, color, context)
        })
        .collect()
}

fn ref_label(
    app: &App,
    badge: &RefBadge,
    extra: &str,
    width: usize,
    color_index: usize,
    context: &ViewContext,
) -> RefLabel {
    let color = lane_color(color_index);
    let checked_out =
        badge.local && matches!(&app.refs.head, Head::Branch(name) if name == &badge.name);
    let prefix = match (checked_out, badge.tag) {
        (true, _) => "✓ ".to_string(),
        (false, true) => format!("{TAG_ICON} "),
        (false, false) => String::new(),
    };
    let marks: Vec<Mark> = [(badge.local, Mark::Local), (badge.remote, Mark::Remote)]
        .into_iter()
        .filter(|(present, _)| *present)
        .map(|(_, mark)| mark)
        .collect();
    let mark_text = |mark: &Mark| match (context.ref_logos, mark) {
        (Some(_), _) => " ".repeat(LOGO_CELLS as usize),
        (None, Mark::Local) => LOCAL_ICON.to_string(),
        (None, Mark::Remote) => context.remote_icon.to_string(),
    };
    let suffix: String = marks
        .iter()
        .map(|mark| format!(" {}", mark_text(mark)))
        .chain([" ".to_string()])
        .collect();
    let room = width.saturating_sub(
        1 + extra.chars().count() + prefix.chars().count() + suffix.chars().count(),
    );
    let name = truncate(&badge.name, room);
    let marks_start = prefix.chars().count() + name.chars().count();
    let mark_offsets = marks
        .iter()
        .enumerate()
        .map(|(position, mark)| {
            let offset = marks_start + 1 + position * (LOGO_CELLS as usize + 1);
            (offset as u16, *mark)
        })
        .collect();
    RefLabel {
        line: Line::from(vec![
            Span::styled(
                format!("{prefix}{name}{suffix}"),
                Style::default().fg(lane_ink()).bg(color),
            ),
            Span::styled(extra.to_string(), Style::default().fg(color)),
        ]),
        marks: mark_offsets,
    }
}

fn lane_ink() -> Color {
    let (red, green, blue) = LABEL_INK;
    Color::Rgb(red, green, blue)
}

fn pick_primary<'a>(refs: &[&'a Ref], head: &Head) -> Option<&'a Ref> {
    let head_branch = refs.iter().find(|reference| matches!(head, Head::Branch(name) if name == &reference.name && reference.kind == RefKind::Local));
    head_branch
        .or_else(|| {
            refs.iter()
                .find(|reference| reference.kind == RefKind::Local)
        })
        .or_else(|| refs.first())
        .copied()
}

pub fn truncate(text: &str, room: usize) -> String {
    if text.chars().count() <= room {
        return text.to_string();
    }
    let kept: String = text.chars().take(room.saturating_sub(1)).collect();
    format!("{kept}…")
}

fn short_date(time: i64) -> String {
    Local
        .timestamp_opt(time, 0)
        .single()
        .map(|date| date.format("%m/%d").to_string())
        .unwrap_or_default()
}

fn short_time(time: i64) -> String {
    Local
        .timestamp_opt(time, 0)
        .single()
        .map(|date| date.format("%H:%M").to_string())
        .unwrap_or_default()
}

fn long_date(time: i64) -> String {
    Local
        .timestamp_opt(time, 0)
        .single()
        .map(|date| date.format("%m/%d/%Y @ %H:%M").to_string())
        .unwrap_or_default()
}

fn draw_console(frame: &mut Frame, console: &Console, area: Rect) {
    let mut lines = vec![
        Line::from(Span::styled(
            format!("console · {}", console.title),
            Style::default().fg(HEADER),
        )),
        Line::default(),
    ];
    for run in &console.runs {
        lines.push(Line::from(Span::styled(
            format!("$ {}", run.command),
            Style::default().fg(KEY).add_modifier(Modifier::BOLD),
        )));
        lines.extend(
            run.lines.iter().map(|text| {
                Line::from(Span::styled(text.clone(), Style::default().fg(PANEL_TEXT)))
            }),
        );
        if run.succeeded == Some(false) {
            lines.push(Line::from(Span::styled(
                "failed",
                Style::default().fg(FAILURE),
            )));
        }
        lines.push(Line::default());
    }
    let overflow = lines.len().saturating_sub(area.height as usize);
    lines.drain(..overflow);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn draw_panel(
    frame: &mut Frame,
    app: &App,
    detail: Option<&Detail>,
    area: Rect,
    place: PanelPlace,
) {
    let block = panel_block(app, place);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if let Some(console) = &app.console {
        draw_console(frame, console, inner);
        return;
    }
    let Some(commit) = app.commits.get(app.selected) else {
        return;
    };
    let mut lines = if place == PanelPlace::Bottom {
        summary_lines(commit, detail)
    } else {
        full_lines(commit, detail)
    };
    if let Some(detail) = detail {
        lines.push(Line::from(Span::styled(
            format!("{} modified", detail.files.len()),
            Style::default().fg(Color::Rgb(232, 200, 72)),
        )));
        let room = (inner.height as usize).saturating_sub(lines.len()).max(1);
        let start = app.file_cursor.saturating_sub(room - 1);
        let width = inner.width.saturating_sub(1) as usize;
        for (position, file) in detail.files.iter().enumerate().skip(start) {
            let highlighted = app.focus == Focus::Detail && position == app.file_cursor;
            lines.push(file_line(file.status, &file.path, width, highlighted));
        }
    }
    let wrap = if place == PanelPlace::Bottom {
        Paragraph::new(lines)
    } else {
        Paragraph::new(lines).wrap(Wrap { trim: false })
    };
    frame.render_widget(
        wrap,
        Rect {
            x: inner.x + 1,
            width: inner.width.saturating_sub(1),
            ..inner
        },
    );
}

fn summary_lines(commit: &Commit, detail: Option<&Detail>) -> Vec<Line<'static>> {
    let subject = detail
        .and_then(|detail| detail.message.lines().next().map(str::to_string))
        .unwrap_or_else(|| commit.subject.clone());
    let hash: String = commit.hash.chars().take(7).collect();
    vec![
        Line::from(Span::styled(
            subject,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(vec![
            Span::styled(commit.author.name.clone(), Style::default().fg(PANEL_TEXT)),
            Span::styled(
                format!(" · {} · {hash}", long_date(commit.author.time)),
                Style::default().fg(HEADER),
            ),
        ]),
    ]
}

fn full_lines(commit: &Commit, detail: Option<&Detail>) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(
        format!("commit {}", &commit.hash[..commit.hash.len().min(10)]),
        Style::default().fg(HEADER),
    ))];
    lines.push(Line::default());
    let message = detail.map_or(commit.subject.clone(), |detail| detail.message.clone());
    for (number, text) in message.lines().enumerate() {
        let style = if number == 0 {
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(PANEL_TEXT)
        };
        lines.push(Line::from(Span::styled(text.to_string(), style)));
    }
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled(
            commit.author.name.clone(),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  authored {}", long_date(commit.author.time)),
            Style::default().fg(HEADER),
        ),
    ]));
    if commit.committer.email != commit.author.email {
        lines.push(Line::from(vec![
            Span::styled(
                commit.committer.name.clone(),
                Style::default().fg(PANEL_TEXT),
            ),
            Span::styled(
                format!("  committed {}", long_date(commit.committer.time)),
                Style::default().fg(HEADER),
            ),
        ]));
    }
    let parents: Vec<String> = commit
        .parents
        .iter()
        .map(|parent| parent.chars().take(7).collect())
        .collect();
    lines.push(Line::from(Span::styled(
        format!("parent: {}", parents.join(" ")),
        Style::default().fg(HEADER),
    )));
    lines.push(Line::default());
    lines
}

fn file_line(status: char, path: &str, width: usize, highlighted: bool) -> Line<'static> {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    let name_room = width.saturating_sub(2);
    let name = truncate(name, name_room);
    let directory_room = width.saturating_sub(2 + name.chars().count() + FILE_GAP.len());
    let directory = truncate_start(directory, directory_room);
    let name_style = if highlighted {
        Style::default().fg(Color::White).bg(SELECTED)
    } else {
        Style::default().fg(PANEL_TEXT)
    };
    let mut spans = vec![
        Span::styled(
            status.to_string(),
            Style::default()
                .fg(status_color(status))
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(name, name_style),
    ];
    if !directory.is_empty() {
        spans.push(Span::styled(
            format!("{FILE_GAP}{directory}"),
            Style::default().fg(HEADER),
        ));
    }
    Line::from(spans)
}

pub fn truncate_start(text: &str, room: usize) -> String {
    let count = text.chars().count();
    if count <= room {
        return text.to_string();
    }
    if room == 0 {
        return String::new();
    }
    let kept: String = text.chars().skip(count - (room - 1)).collect();
    format!("…{kept}")
}

fn panel_block(app: &App, place: PanelPlace) -> Block<'static> {
    let border = if app.focus == Focus::Detail {
        Color::Rgb(100, 140, 230)
    } else {
        Color::Rgb(60, 64, 80)
    };
    let borders = if place == PanelPlace::Side {
        Borders::LEFT
    } else {
        Borders::TOP
    };
    Block::default()
        .borders(borders)
        .border_style(Style::default().fg(border))
}

fn status_color(status: char) -> Color {
    match status {
        'A' => Color::Rgb(122, 196, 80),
        'D' => Color::Rgb(226, 72, 72),
        'R' => Color::Rgb(86, 182, 230),
        _ => Color::Rgb(232, 200, 72),
    }
}

type Hint = (&'static str, &'static str);

const HELP_HINT: Hint = ("?", "help");
const HELP_WIDTH: u16 = 108;
const HELP_INDENT: usize = 6;
const HINT_GAP: &str = "  ";

pub fn hints(app: &App) -> Vec<Hint> {
    if app.help_open {
        return vec![("j/k", "scroll"), ("?/esc/q", "close help")];
    }
    if app.confirm.is_some() {
        return vec![("y/enter", "confirm"), ("any other key", "cancels")];
    }
    if let Some(picker) = &app.picker {
        return match picker.purpose {
            PickerPurpose::Checkout => vec![
                ("type", "to filter"),
                ("↑/↓", "move"),
                ("enter", "check out"),
                ("esc", "cancel"),
            ],
            PickerPurpose::Reset => vec![
                ("↑/↓", "choose the mode"),
                ("enter", "reset"),
                ("esc", "cancel"),
            ],
            PickerPurpose::Jump | PickerPurpose::Find => vec![
                ("type", "to filter"),
                ("↑/↓", "move"),
                ("enter", "jump"),
                ("shift-enter", "check out"),
                ("ctrl-u", "clear"),
                ("esc", "close"),
            ],
        };
    }
    if app.focus == Focus::Detail {
        return vec![
            ("j/k", "files"),
            ("esc", "back to graph"),
            ("enter", "review in tuicr"),
            ("y", "copy hash"),
            HELP_HINT,
        ];
    }
    let mut graph = Vec::new();
    if app.rebasing {
        graph.push(("x", "abort rebase"));
    }
    graph.extend([
        ("j/k", "move"),
        ("/", "find"),
        ("tab", "detail"),
        ("b", "branches"),
        ("space", "check out"),
        ("enter", "review"),
        ("y", "copy hash"),
        ("]/[", "next ref"),
        ("h", "HEAD"),
        ("n/N", "next match"),
        ("R", "reset"),
        ("r", "rebase"),
        ("f", "fetch"),
        ("p/P", "push"),
        ("q", "quit"),
        HELP_HINT,
    ]);
    graph
}

fn hint_width((key, label): Hint) -> usize {
    key.chars().count() + 1 + label.chars().count() + HINT_GAP.len()
}

pub fn fitting_hints(hints: &[Hint], width: usize) -> Vec<Hint> {
    let closing = hints.last().copied().filter(|hint| *hint == HELP_HINT);
    let reserved = closing.map_or(0, hint_width);
    let mut used = 1 + reserved;
    let mut kept: Vec<Hint> = Vec::new();
    for hint in hints.iter().copied().filter(|hint| Some(*hint) != closing) {
        used += hint_width(hint);
        if used > width {
            break;
        }
        kept.push(hint);
    }
    kept.extend(closing);
    kept
}

fn draw_hints(frame: &mut Frame, app: &App, area: Rect) {
    let key_style = Style::default().fg(KEY).add_modifier(Modifier::BOLD);
    let label_style = Style::default().fg(HEADER);
    let mut spans = vec![Span::raw(" ")];
    for (key, label) in fitting_hints(&hints(app), area.width as usize) {
        spans.push(Span::styled(key, key_style));
        spans.push(Span::styled(format!(" {label}{HINT_GAP}"), label_style));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Graph",
        &[
            ("j / k, ↓ / ↑", "next / previous commit"),
            ("g / G", "first / last commit"),
            ("ctrl-d / ctrl-u", "half page down / up, the view follows"),
            ("ctrl-f / ctrl-b", "page down / up (also PgDn / PgUp)"),
            ("ctrl-e / ctrl-y", "scroll the view, the selection stays"),
            ("z", "center the view on the selection"),
            ("] / [", "next / previous commit with a branch or tag"),
            ("h", "jump to the checked-out commit"),
            ("n / N", "next / previous commit of the last find"),
            ("ctrl-o", "go back to where you were before a jump"),
            ("y / Y", "copy the hash / the subject"),
            ("enter", "review the commit in tuicr"),
            (
                "space",
                "check out a branch of the commit (reset to the remote asks first)",
            ),
            (
                "R",
                "reset the current branch to this commit: soft, mixed or hard (asks first)",
            ),
            (
                "r",
                "rebase the current branch onto this commit or its branch (asks first)",
            ),
            ("x", "abort a rebase in progress"),
            (
                "f",
                "fetch now (kraken also fetches every minute and follows outside changes)",
            ),
            (
                "p",
                "push the current branch (sets the upstream on the first push)",
            ),
            (
                "P",
                "force push the current branch with --force-with-lease (asks first)",
            ),
            ("tab", "focus the detail panel"),
            ("d", "show / hide the detail panel"),
            ("< / >", "narrow / widen the graph column"),
        ],
    ),
    (
        "Find",
        &[
            ("/", "fuzzy find a commit, branch or tag"),
            ("b", "fuzzy find a branch or tag"),
            ("↑ / ↓, ctrl-n / ctrl-p", "move in the list (also tab)"),
            ("PgDn / PgUp", "move ten entries"),
            ("ctrl-u", "clear the filter"),
            ("enter", "jump to it"),
            ("shift-enter", "check out the highlighted branch"),
            ("esc", "close the list"),
        ],
    ),
    (
        "Detail panel",
        &[
            ("j / k", "move through the changed files"),
            ("enter", "review the commit in tuicr"),
            ("tab / esc", "back to the graph"),
        ],
    ),
    (
        "General",
        &[
            ("?", "show / hide this help"),
            ("esc / backspace", "back"),
            ("q", "quit"),
        ],
    ),
];

fn help_lines(width: u16) -> Vec<Line<'static>> {
    let stacked = width < HELP_WIDTH;
    let description_room = usize::from(width.saturating_sub(2 + HELP_INDENT as u16)).max(1);
    let mut lines = Vec::new();
    for (section, keys) in HELP {
        lines.push(Line::from(Span::styled(
            format!(" {section}"),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )));
        for (key, description) in *keys {
            if !stacked {
                lines.push(Line::from(vec![
                    Span::styled(format!("   {key:<24}"), Style::default().fg(MATCH)),
                    Span::styled(description.to_string(), Style::default().fg(PANEL_TEXT)),
                ]));
                continue;
            }
            lines.push(Line::from(Span::styled(
                format!("   {key}"),
                Style::default().fg(MATCH),
            )));
            lines.extend(
                wrap_words(description, description_room)
                    .into_iter()
                    .map(|text| {
                        Line::from(Span::styled(
                            format!("{}{text}", " ".repeat(HELP_INDENT)),
                            Style::default().fg(PANEL_TEXT),
                        ))
                    }),
            );
        }
        lines.push(Line::default());
    }
    lines
}

fn help_area(full: Rect) -> Rect {
    let width = HELP_WIDTH.min(full.width);
    let rows = help_lines(width).len() as u16;
    let height = (rows + 2).min(full.height);
    Rect {
        x: full.x + (full.width - width) / 2,
        y: full.y + (full.height - height) / 2,
        width,
        height,
    }
}

pub fn help_max_scroll(full: Rect) -> usize {
    let area = help_area(full);
    help_lines(area.width)
        .len()
        .saturating_sub(usize::from(area.height.saturating_sub(2)))
}

pub fn wrap_words(text: &str, room: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let needed =
            current.chars().count() + usize::from(!current.is_empty()) + word.chars().count();
        if !current.is_empty() && needed > room {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn draw_help(frame: &mut Frame, full: Rect, scroll: usize) {
    let area = help_area(full);
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Keybindings ")
        .border_style(Style::default().fg(Color::Rgb(100, 140, 230)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines = help_lines(area.width);
    let overflow = lines.len().saturating_sub(inner.height as usize);
    let skipped = scroll.min(overflow);
    frame.render_widget(
        Paragraph::new(lines.into_iter().skip(skipped).collect::<Vec<_>>()),
        inner,
    );
}

fn draw_status(frame: &mut Frame, app: &App, context: &ViewContext, area: Rect) {
    let head = match &app.refs.head {
        Head::Branch(name) => name.clone(),
        Head::Detached(hash) => format!("detached {}", hash.chars().take(7).collect::<String>()),
    };
    let loading = if app.loading_done {
        ""
    } else {
        " (loading…)"
    };
    let sync = if app.sync_note.is_empty() {
        String::new()
    } else {
        format!(" · {}", app.sync_note)
    };
    let spinner = if app.busy {
        SPINNER[app.spinner % SPINNER.len()]
    } else {
        ' '
    };
    let count = match app.commits.len() {
        1 => "1 commit".to_string(),
        count => format!("{count} commits"),
    };
    let narrow = compact(area.width);
    let text = match (narrow, app.status.is_empty()) {
        (true, false) => format!(" {spinner} "),
        (true, true) => format!(" {spinner} {head} · {count}{loading}{sync}  "),
        (false, _) => format!(
            " {spinner} {} · {} · {count}{}{}  ",
            context.repo_name, head, loading, sync,
        ),
    };
    let tone = match app.status_tone {
        Tone::Info => PANEL_TEXT,
        Tone::Success => SUCCESS,
        Tone::Error => FAILURE,
    };
    let mut spans = Vec::new();
    if app.rebasing {
        spans.push(Span::styled(
            if narrow {
                " REBASING · x abort "
            } else {
                " REBASING · resolve the conflicts, then git rebase --continue · x abort "
            },
            Style::default()
                .fg(Color::White)
                .bg(Color::Rgb(170, 50, 50))
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(
        text,
        Style::default().fg(HEADER).bg(Color::Rgb(28, 30, 40)),
    ));
    spans.push(Span::styled(
        app.status.clone(),
        Style::default().fg(tone).bg(Color::Rgb(28, 30, 40)),
    ));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_picker(frame: &mut Frame, app: &App, full: Rect, remote_icon: &str) {
    let Some(picker) = &app.picker else {
        return;
    };
    let (width, height) = if compact(full.width) {
        (full.width, full.height)
    } else {
        (
            (full.width / 2).max(40).min(full.width),
            (full.height * 2 / 3).max(6).min(full.height),
        )
    };
    let area = Rect {
        x: full.x + (full.width - width) / 2,
        y: full.y + (full.height - height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, area);
    let title = match picker.purpose {
        PickerPurpose::Jump => "Jump to branch or tag",
        PickerPurpose::Find => "Find a commit, branch or tag",
        PickerPurpose::Checkout => "Check out a branch",
        PickerPurpose::Reset => "Reset the current branch to this commit",
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" {title} "))
        .title_bottom(
            Line::from(format!(" {}/{} ", picker.matches(), picker.items.len())).right_aligned(),
        )
        .border_style(Style::default().fg(Color::Rgb(100, 140, 230)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines = vec![Line::from(Span::styled(
        format!("filter: {}▌", picker.filter),
        Style::default().fg(PANEL_TEXT),
    ))];
    let room = inner.height.saturating_sub(1) as usize;
    let start = picker.cursor.saturating_sub(room.saturating_sub(1));
    for (position, (entry, matches)) in picker
        .window(start, room)
        .into_iter()
        .enumerate()
        .map(|(position, item)| (position + start, item))
    {
        let base = if position == picker.cursor {
            Style::default().bg(SELECTED).fg(Color::White)
        } else {
            Style::default().fg(PANEL_TEXT)
        };
        let icon = match entry.kind {
            EntryKind::Commit => COMMIT_ICON,
            EntryKind::Local => BRANCH_ICON,
            EntryKind::Remote => remote_icon,
            EntryKind::Tag => TAG_ICON,
            EntryKind::Action => RESET_ICON,
        };
        let mut spans = vec![Span::styled(format!(" {icon} "), base.fg(HEADER))];
        spans.extend(entry.label.chars().enumerate().map(|(index, character)| {
            let style = if matches.contains(&index) {
                base.fg(MATCH).add_modifier(Modifier::BOLD)
            } else {
                base
            };
            Span::styled(character.to_string(), style)
        }));
        if !entry.detail.is_empty() {
            spans.push(Span::styled(format!("  {}", entry.detail), base.fg(HEADER)));
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    use super::*;
    use crate::git::{ChangedFile, Commit, Head, Person, Ref, RefKind, Refs};
    use crate::ui::state::{Action, PendingAction};

    fn commit(hash: &str, parents: &[&str], subject: &str) -> Commit {
        let person = Person {
            name: "Ada Lovelace".to_string(),
            email: "ada@example.com".to_string(),
            time: 1_791_633_600,
        };
        Commit {
            hash: hash.to_string(),
            parents: parents.iter().map(|parent| parent.to_string()).collect(),
            author: person.clone(),
            committer: person,
            subject: subject.to_string(),
        }
    }

    fn app() -> App {
        let refs = vec![
            Ref {
                name: "main".to_string(),
                kind: RefKind::Local,
                target: "c0".to_string(),
            },
            Ref {
                name: "origin/main".to_string(),
                kind: RefKind::Remote {
                    remote: "origin".to_string(),
                },
                target: "c0".to_string(),
            },
            Ref {
                name: "feature".to_string(),
                kind: RefKind::Local,
                target: "c1".to_string(),
            },
        ];
        let mut app = App::new(Refs {
            refs,
            head: Head::Branch("main".to_string()),
        });
        app.add_commits(
            vec![
                commit("c0", &["c2"], "Merge-free subject"),
                commit("c1", &["c2"], "Feature work"),
                commit("c2", &[], "Initial commit"),
            ],
            10,
        );
        app
    }

    fn app_with_tag() -> App {
        let mut refs = app().refs;
        refs.refs.push(Ref {
            name: "v1.0".to_string(),
            kind: RefKind::Tag,
            target: "c0".to_string(),
        });
        let mut app = App::new(refs);
        app.add_commits(
            vec![
                commit("c0", &["c2"], "Merge-free subject"),
                commit("c1", &["c2"], "Feature work"),
                commit("c2", &[], "Initial commit"),
            ],
            10,
        );
        app
    }

    fn render(app: &App, width: u16, detail: Option<&Detail>) -> ratatui::buffer::Buffer {
        render_sized(app, width, 20, detail)
    }

    fn render_sized(
        app: &App,
        width: u16,
        height: u16,
        detail: Option<&Detail>,
    ) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let context = ViewContext {
            graph: GraphWidget::Text,
            detail,
            remote_icon: "G",
            ref_logos: None,
            repo_name: "kraken",
        };
        terminal
            .draw(|frame| draw(frame, app, &context))
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    fn line(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol().to_string())
            .collect()
    }

    fn detail() -> Detail {
        Detail {
            message: "Merge-free subject\n\nLonger body".to_string(),
            files: vec![
                ChangedFile {
                    status: 'M',
                    path: "src/main.rs".to_string(),
                },
                ChangedFile {
                    status: 'A',
                    path: "src/new.rs".to_string(),
                },
            ],
        }
    }

    #[test]
    fn header_names_the_columns() {
        let buffer = render(&app(), 160, None);
        let header = line(&buffer, 0);
        for title in ["BRANCH / TAG", "GRAPH", "COMMIT MESSAGE", "DATE"] {
            assert!(header.contains(title), "{title} missing in {header:?}");
        }
    }

    #[test]
    fn rows_show_ref_label_extra_count_message_and_date() {
        let mut app = app_with_tag();
        app.apply(Action::Down, 10);
        let buffer = render(&app, 160, None);
        let first = line(&buffer, 1);
        assert!(first.contains("✓ main"), "{first:?}");
        assert!(first.contains("+1"), "{first:?}");
        assert!(first.contains("Merge-free subject"), "{first:?}");
        assert!(first.contains("10/10"), "{first:?}");
        assert!(line(&buffer, 2).contains("feature"));
    }

    #[test]
    fn selected_row_is_highlighted_across_the_message() {
        let mut app = app();
        app.apply(crate::ui::state::Action::Down, 10);
        let buffer = render(&app, 160, None);
        let message_x = line(&buffer, 2).find("Feature work").expect("message") as u16;
        assert_ne!(buffer[(message_x, 2)].bg, Color::Reset);
        assert_eq!(buffer[(message_x, 3)].bg, Color::Reset);
    }

    #[test]
    fn console_of_the_last_git_operation_replaces_the_commit_detail() {
        let mut app = app();
        app.open_console("check out");
        app.console_event(crate::git::ConsoleEvent::Started(
            "git switch main".to_string(),
        ));
        app.console_event(crate::git::ConsoleEvent::Line {
            text: "Switched to branch 'main'".to_string(),
            transient: false,
        });
        let buffer = render(&app, 160, Some(&detail()));
        let screen: String = (0..buffer.area.height)
            .map(|y| line(&buffer, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("$ git switch main"), "{screen}");
        assert!(screen.contains("Switched to branch 'main'"), "{screen}");
        assert!(!screen.contains("2 modified"), "{screen}");
    }

    #[test]
    fn detail_panel_lists_the_changed_files() {
        let buffer = render(&app(), 160, Some(&detail()));
        let screen: String = (0..buffer.area.height)
            .map(|y| line(&buffer, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("2 modified"), "{screen}");
        assert!(screen.contains("M main.rs  src"), "{screen}");
        assert!(screen.contains("Ada Lovelace"), "{screen}");
    }

    #[test]
    fn long_file_paths_keep_one_line_and_shorten_their_folder_from_the_left() {
        let line = file_line('M', "src/domain/composant/repository.test.ts", 30, false);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.to_string())
            .collect();
        assert_eq!(text, "M repository.test.ts  …mposant");
        assert_eq!(text.chars().count(), 30);
    }

    fn screen(buffer: &ratatui::buffer::Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| line(buffer, y))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_phone_width_shows_the_branch_inline_before_the_subject() {
        let buffer = render(&app(), 48, None);
        let row = line(&buffer, 1);
        assert!(row.find("main").unwrap() < row.find("Merge-free subject").unwrap());
    }

    #[test]
    fn a_phone_width_gives_the_message_most_of_the_row() {
        let buffer = render(&app(), 48, None);
        assert!(line(&buffer, 2).contains("feature \u{f109}  Feature work"));
    }

    #[test]
    fn a_tall_narrow_terminal_shows_a_summary_of_the_commit_below_the_graph() {
        let buffer = render_sized(&app(), 48, 40, Some(&detail()));
        let text = screen(&buffer);
        assert!(text.contains("2 modified") && !text.contains("authored"));
    }

    #[test]
    fn focusing_the_detail_on_a_narrow_terminal_gives_it_the_whole_screen() {
        let mut app = app();
        app.panel_visible = false;
        app.apply(Action::FocusNext, 10);
        let text = screen(&render_sized(&app, 48, 20, Some(&detail())));
        assert!(text.contains("authored") && !text.contains("Feature work"));
    }

    #[test]
    fn a_narrow_status_bar_shows_the_message_instead_of_the_repository() {
        let mut app = app();
        app.succeed("copied the hash");
        let status = line(&render(&app, 48, None), 18);
        assert!(status.contains("copied the hash") && !status.contains("kraken"));
    }

    #[test]
    fn a_narrow_help_puts_each_description_under_its_key() {
        let lines: Vec<String> = help_lines(48).iter().map(|line| line.to_string()).collect();
        let key = lines.iter().position(|line| line.trim() == "z").unwrap();
        assert_eq!(lines[key + 1].trim(), "center the view on the selection");
    }

    #[test]
    fn help_never_scrolls_past_its_last_line() {
        let full = Rect::new(0, 0, 48, 20);
        let shown = usize::from(help_area(full).height - 2);
        assert_eq!(help_max_scroll(full) + shown, help_lines(48).len());
    }

    #[test]
    fn words_wrap_without_breaking_them() {
        assert_eq!(
            wrap_words("check out a branch of the commit", 12),
            vec!["check out a", "branch of", "the commit"]
        );
    }

    #[test]
    fn a_tap_on_a_row_selects_it_and_a_second_tap_opens_its_detail() {
        let mut app = app();
        app.panel_visible = false;
        let full = Rect::new(0, 0, 48, 20);
        let index = row_at(&app, full, 30, 2).unwrap();
        app.click(index, 10);
        let selected = app.selected;
        app.click(index, 10);
        assert_eq!((selected, app.focus), (1, Focus::Detail));
    }

    #[test]
    fn a_tap_below_the_last_commit_selects_nothing() {
        assert_eq!(row_at(&app(), Rect::new(0, 0, 48, 20), 30, 10), None);
    }

    #[test]
    fn detail_panel_is_hidden_on_a_narrow_terminal() {
        let buffer = render(&app(), 100, Some(&detail()));
        let screen: String = (0..buffer.area.height)
            .map(|y| line(&buffer, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!screen.contains("2 modified"));
    }

    #[test]
    fn tall_rows_give_each_commit_two_lines_with_author_and_hash_below() {
        let mut app = app();
        app.row_lines = 2;
        let buffer = render(&app, 160, None);
        assert!(line(&buffer, 1).contains("Merge-free subject"));
        assert!(
            line(&buffer, 2).contains("Ada Lovelace · c0"),
            "{:?}",
            line(&buffer, 2)
        );
        assert!(line(&buffer, 3).contains("Feature work"));
    }

    #[test]
    fn file_under_the_cursor_is_highlighted_when_the_panel_has_focus() {
        let mut app = app();
        app.file_count = 2;
        app.apply(Action::FocusNext, 10);
        app.apply(Action::Down, 10);
        let buffer = render(&app, 160, Some(&detail()));
        let row = (0..buffer.area.height)
            .find(|&y| line(&buffer, y).contains("A new.rs"))
            .expect("file row");
        let text = line(&buffer, row);
        let x = text[..text.find("new.rs").expect("path")].chars().count() as u16;
        assert_ne!(buffer[(x, row)].bg, Color::Reset);
    }

    #[test]
    fn tall_rows_show_two_refs_without_a_counter() {
        let mut app = app_with_tag();
        app.row_lines = 2;
        app.apply(Action::Down, 10);
        let buffer = render(&app, 160, None);
        assert!(
            line(&buffer, 1).contains("✓ main"),
            "{:?}",
            line(&buffer, 1)
        );
        assert!(line(&buffer, 2).contains("v1.0"), "{:?}", line(&buffer, 2));
        assert!(!line(&buffer, 1).contains("+1"));
    }

    #[test]
    fn local_branch_and_its_remote_share_one_label_ending_with_both_icons() {
        let buffer = render(&app(), 160, None);
        assert!(
            line(&buffer, 1).contains(&format!("✓ main {LOCAL_ICON} G")),
            "{:?}",
            line(&buffer, 1)
        );
    }

    #[test]
    fn local_only_branch_ends_with_the_local_icon_alone() {
        let buffer = render(&app(), 160, None);
        assert!(
            line(&buffer, 2).contains(&format!("feature {LOCAL_ICON} ")),
            "{:?}",
            line(&buffer, 2)
        );
    }

    #[test]
    fn remote_only_branch_drops_the_remote_prefix_and_ends_with_the_remote_icon() {
        let mut refs = app().refs;
        refs.refs.push(Ref {
            name: "origin/review".to_string(),
            kind: RefKind::Remote {
                remote: "origin".to_string(),
            },
            target: "c1".to_string(),
        });
        let mut app = App::new(refs);
        app.add_commits(
            vec![
                commit("c0", &["c2"], "Merge-free subject"),
                commit("c1", &["c2"], "Feature work"),
                commit("c2", &[], "Initial commit"),
            ],
            10,
        );
        app.apply(Action::Down, 10);
        let buffer = render(&app, 160, None);
        assert!(
            line(&buffer, 3).contains("review G"),
            "{:?}",
            line(&buffer, 3)
        );
    }

    #[test]
    fn pixel_logos_get_two_blank_cells_each_right_after_the_name() {
        let app = app();
        let logos = RefLogos {
            local: Vec::new(),
            remote: Vec::new(),
        };
        let context = ViewContext {
            graph: GraphWidget::Text,
            detail: None,
            remote_icon: "G",
            ref_logos: Some(&logos),
            repo_name: "kraken",
        };
        let badge = &ref_badges(&app.refs_at(0))[0];
        let label = ref_label(&app, badge, "", 40, 0, &context);
        assert_eq!(label.marks, vec![(7, Mark::Local), (10, Mark::Remote)]);
    }

    #[test]
    fn selected_row_lists_its_hidden_refs_in_a_dropdown_without_moving_the_next_rows() {
        let app = app_with_tag();
        let buffer = render(&app, 160, None);
        assert!(
            line(&buffer, 1).contains("✓ main"),
            "{:?}",
            line(&buffer, 1)
        );
        assert!(line(&buffer, 1).contains("+1"), "{:?}", line(&buffer, 1));
        assert!(line(&buffer, 2).contains("v1.0"), "{:?}", line(&buffer, 2));
        assert!(
            line(&buffer, 2).contains("Feature work"),
            "{:?}",
            line(&buffer, 2)
        );
        assert_eq!(buffer[(0, 2)].bg, DROPDOWN);
    }

    #[test]
    fn unselected_rows_keep_their_refs_folded() {
        let mut app = app_with_tag();
        app.apply(Action::Down, 10);
        let buffer = render(&app, 160, None);
        assert!(!line(&buffer, 2).contains("v1.0"), "{:?}", line(&buffer, 2));
    }

    fn screen_text(buffer: &ratatui::buffer::Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| line(buffer, y))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn confirmation_is_shown_with_a_default_no() {
        let mut app = app();
        app.confirm = Some(crate::ui::state::Confirmation {
            message: "Reset staging to origin/staging?".to_string(),
            action: PendingAction::Checkout("origin/staging".to_string()),
        });
        let text = screen_text(&render(&app, 160, None));
        assert!(text.contains("Reset staging to origin/staging?"), "{text}");
        assert!(text.contains("[Y/n]"), "{text}");
    }

    #[test]
    fn a_confirmation_fits_a_terminal_narrower_than_its_minimum() {
        let mut app = app();
        app.confirm = Some(crate::ui::state::Confirmation {
            message: "Reset?".to_string(),
            action: PendingAction::Checkout("x".to_string()),
        });
        let text = screen_text(&render_sized(&app, 20, 10, None));
        assert!(text.contains("Confirm"), "{text}");
    }

    #[test]
    fn checkout_list_has_its_own_title() {
        let mut app = app();
        app.apply(Action::Checkout, 10);
        let text = screen_text(&render(&app, 160, None));
        assert!(text.contains("Check out a branch"), "{text}");
    }

    #[test]
    fn checked_out_commit_has_its_own_background_when_not_selected() {
        let mut app = app();
        app.apply(Action::Down, 10);
        let buffer = render(&app, 160, None);
        let x = line(&buffer, 1)
            .find("Merge-free subject")
            .expect("message") as u16;
        assert_eq!(buffer[(x, 1)].bg, HEAD_ROW);
        let selected_x = line(&buffer, 2).find("Feature work").expect("message") as u16;
        assert_eq!(buffer[(selected_x, 2)].bg, SELECTED);
    }

    #[test]
    fn finder_shows_commit_details_and_highlights_matched_letters() {
        let mut app = app();
        app.apply(Action::OpenFinder, 10);
        for character in "fwork".chars() {
            app.apply(Action::PickerChar(character), 10);
        }
        let buffer = render(&app, 160, None);
        let row = (0..buffer.area.height)
            .find(|&y| line(&buffer, y).contains("Feature work  c1"))
            .expect("finder row");
        assert!(
            line(&buffer, row).contains("c1"),
            "{:?}",
            line(&buffer, row)
        );
        let text = line(&buffer, row);
        let x = text[..text.find("Feature work").expect("label")]
            .chars()
            .count() as u16;
        assert_eq!(buffer[(x, row)].fg, MATCH);
        assert_ne!(buffer[(x + 1, row)].fg, MATCH);
    }

    fn last_line(buffer: &ratatui::buffer::Buffer) -> String {
        line(buffer, buffer.area.height - 1)
    }

    #[test]
    fn hint_bar_follows_the_context() {
        let mut app = app();
        assert!(last_line(&render(&app, 160, None)).contains("? help"));
        app.apply(Action::OpenFinder, 10);
        assert!(last_line(&render(&app, 160, None)).contains("shift-enter check out"));
        app.apply(Action::Back, 10);
        app.apply(Action::FocusNext, 10);
        assert!(last_line(&render(&app, 160, None)).contains("j/k files"));
        app.confirm = Some(crate::ui::state::Confirmation {
            message: "Reset?".to_string(),
            action: PendingAction::Checkout("x".to_string()),
        });
        assert!(last_line(&render(&app, 160, None)).contains("y/enter confirm"));
    }

    #[test]
    fn hints_drop_the_least_useful_keys_first_and_always_keep_help() {
        let app = app();
        let narrow = last_line(&render(&app, 60, None));
        assert!(narrow.contains("j/k move"), "{narrow:?}");
        assert!(narrow.contains("? help"), "{narrow:?}");
        assert!(!narrow.contains("f fetch"), "{narrow:?}");
        let wide = last_line(&render(&app, 220, None));
        assert!(wide.contains("f fetch"), "{wide:?}");
    }

    #[test]
    fn a_rebase_in_progress_puts_its_abort_key_first() {
        let mut app = app();
        app.rebasing = true;
        assert_eq!(hints(&app)[0], ("x", "abort rebase"));
    }

    #[test]
    fn errors_are_red_and_successes_green_in_the_status_bar() {
        let mut app = app();
        app.fail("cannot check out");
        let buffer = render(&app, 160, None);
        let status = line(&buffer, buffer.area.height - 2);
        let x = status.find("cannot").expect("message") as u16;
        assert_eq!(buffer[(x, buffer.area.height - 2)].fg, FAILURE);
        app.succeed("checked out");
        let buffer = render(&app, 160, None);
        let status = line(&buffer, buffer.area.height - 2);
        let x = status.find("checked").expect("message") as u16;
        assert_eq!(buffer[(x, buffer.area.height - 2)].fg, SUCCESS);
    }

    #[test]
    fn the_spinner_turns_while_kraken_is_busy() {
        let mut app = app();
        app.busy = true;
        let first = line(&render(&app, 160, None), 18);
        app.spinner += 1;
        let second = line(&render(&app, 160, None), 18);
        assert_ne!(first, second);
    }

    #[test]
    fn lists_show_how_many_entries_match() {
        let mut app = app();
        app.apply(Action::OpenFinder, 10);
        app.apply(Action::PickerChar('f'), 10);
        let text = screen_text(&render(&app, 160, None));
        assert!(text.contains("/6 "), "{text}");
    }

    #[test]
    fn help_screen_lists_the_keybindings() {
        let mut app = app();
        app.apply(Action::ToggleHelp, 10);
        let text = screen_text(&render_sized(&app, 160, 50, None));
        for expected in [
            "Keybindings",
            "space",
            "shift-enter",
            "check out",
            "fuzzy find",
        ] {
            assert!(text.contains(expected), "{expected} missing:\n{text}");
        }
    }

    #[test]
    fn rebase_in_progress_shows_a_banner_with_the_abort_key() {
        let mut app = app();
        app.rebasing = true;
        let buffer = render(&app, 160, None);
        let status = line(&buffer, buffer.area.height - 2);
        assert!(status.contains("REBASING"), "{status:?}");
        assert!(status.contains("x abort"), "{status:?}");
    }

    #[test]
    fn help_and_hints_mention_reset_and_rebase() {
        let mut app = app();
        assert!(last_line(&render(&app, 200, None)).contains("R reset"));
        app.apply(Action::ToggleHelp, 10);
        let text = screen_text(&render_sized(&app, 160, 50, None));
        assert!(text.contains("rebase the current branch"), "{text}");
        assert!(text.contains("reset the current branch"), "{text}");
    }

    #[test]
    fn help_scrolls_when_it_does_not_fit() {
        let mut app = app();
        app.apply(Action::ToggleHelp, 10);
        assert!(!screen_text(&render(&app, 160, None)).contains("General"));
        for _ in 0..30 {
            app.apply(Action::Down, 10);
        }
        assert!(screen_text(&render(&app, 160, None)).contains("General"));
    }

    #[test]
    fn status_bar_shows_the_sync_note() {
        let mut app = app();
        app.sync_note = "fetched 14:03".to_string();
        let buffer = render(&app, 160, None);
        assert!(line(&buffer, buffer.area.height - 2).contains("fetched 14:03"));
    }

    #[test]
    fn graph_column_keeps_a_minimum_share_of_the_width() {
        let app = app();
        assert_eq!(graph_columns(&app, 100), 18);
        assert_eq!(graph_columns(&app, 5), 2);
    }
}
