//! The dashboard: Spotify's Home as a desktop start page (a tinted header, chips, quick
//! tiles of your Spotify library, then shelves of large cards), beside Home; what's played
//! from it plays as its songs found on YouTube Music. A two-finger sideways swipe over
//! either page, or the arrow at the page's right edge, slides between the two. The layout
//! draws a [`View`], so where it comes from can change without it.

use egui::{Color32, CornerRadius, Event, MouseWheelSource, MouseWheelUnit, Rect, Sense, TouchPhase, Ui, Vec2, pos2, vec2};

use super::widgets::{self, chip, h_scroll, shelf_arrows, shelf_header_action};
use super::{Action, App, Page, arrive};
use crate::theme::{self, icon};
use crate::transfer::Account;
use crate::transfer::spotify::dashboard as sp;

/// The big cards' side, and the room between them.
const MIX: f32 = 180.0;
const GAP: f32 = 18.0;
/// A quick tile's height, its picture as wide.
const TILE_H: f32 = 56.0;
const TILES: usize = 6;

/// How far two fingers go before the gesture is told sideways or not, points.
const LOCK: f32 = 8.0;
/// How much more sideways than up or down a swipe between the pages goes.
const STEEP: f32 = 1.3;
/// No word from fingers that said when they landed: they've lifted unheard (egui waits as
/// long). Fingers that didn't say so are taken as gone sooner.
const LOST_PHASED: f64 = 1.0;
const LOST: f64 = 0.2;
/// How long the page takes to settle, as written.
const SETTLE: f64 = 0.36;

/// The service `page` is of: showing it puts the app in that service. `None`: either's.
pub(super) fn service_of(page: &Page) -> Option<Service> {
    match page {
        Page::Home => Some(Service::YouTube),
        Page::Dashboard | Page::SpotifyList(_) => Some(Service::Spotify),
        _ => None,
    }
}

/// Home and the dashboard: the two pages a swipe moves between.
pub(super) fn paired(page: &Page) -> bool {
    matches!(page, Page::Home | Page::Dashboard)
}

fn other(page: &Page) -> Page {
    if *page == Page::Dashboard { Page::Home } else { Page::Dashboard }
}

/// Sliding between the pages, between frames.
#[derive(Default)]
pub(super) struct Slide {
    gesture: Gesture,
    /// The page coming to rest: from this offset (points), since then (app time).
    settle: Option<(f32, f64)>,
    /// The visit going on is a slide between the two: their feed isn't fetched again.
    pub(super) switching: bool,
    /// How wide the pages are, as last drawn.
    width: f32,
    /// Where the page being drawn shows, its margin in the panel included.
    clip: Option<Rect>,
}

/// Which service the app is for: its name and logo, its sidebar, and its home. Home is
/// YouTube Music's, the dashboard Spotify's.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Service {
    #[default]
    YouTube,
    Spotify,
}

impl Service {
    pub(super) fn home(self) -> Page {
        match self {
            Self::YouTube => Page::Home,
            Self::Spotify => Page::Dashboard,
        }
    }

    /// What's saved for it.
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::YouTube => "",
            Self::Spotify => "spotify",
        }
    }

    pub(super) fn from_key(v: Option<&str>) -> Self {
        if v == Some("spotify") { Self::Spotify } else { Self::YouTube }
    }
}

/// The page's margin on the left of its panel (the central panel's in `ui::App::ui`): the
/// pages slide through it, and the dashboard's header runs into it.
const PAGE_MARGIN: f32 = 28.0;
const SPOTIFY_GREEN: Color32 = Color32::from_rgb(0x1e, 0xd7, 0x60);

impl Slide {
    /// The shown page's offset as it comes to rest, 0 once it has.
    fn settling(&mut self, now: f64) -> f32 {
        let Some((from, since)) = self.settle else { return 0.0 };
        let t = if theme::anim_off() { 1.0 } else { ((now - since) / theme::secs(SETTLE)) as f32 };
        if t >= 1.0 {
            self.settle = None;
            return 0.0;
        }
        from * (1.0 - theme::ease_out(t))
    }

    /// This frame's swipe over pages in `rect`, of which `insets` (top, bottom) are under
    /// the glass bars; `blocked`: something covers the pages. When fingers that swiped let
    /// go: where the page was and how fast it went.
    fn sense(&mut self, ui: &Ui, rect: Rect, insets: [f32; 2], blocked: bool, now: f64) -> Option<(f32, f32)> {
        let from = self.settling(now);
        let over = !blocked && ui.rect_contains_pointer(unobscured(rect, insets));
        let shelf = ui.input(|i| i.pointer.latest_pos()).and_then(|p| sideways_at(ui.ctx(), p));
        let events = ui.input(|i| i.events.clone());
        self.gesture.feed(&events, now, over, shelf, from)
    }
}

/// The part of the pages in `rect` that isn't under the glass bars, `insets` (top, bottom) deep.
fn unobscured(rect: Rect, insets: [f32; 2]) -> Rect {
    Rect::from_x_y_ranges(rect.x_range(), rect.top() + insets[0]..=rect.bottom() - insets[1])
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Owner {
    #[default]
    Nobody,
    /// Begun over the page, and not yet told which way it goes.
    Deciding,
    /// Someone else's: up and down, a shelf's own scroll, or begun off the page.
    Theirs,
    /// A swipe between the pages, the coasting after it too.
    Ours,
}

/// Two fingers on a trackpad, between frames.
#[derive(Default)]
struct Gesture {
    owner: Owner,
    fingers: bool,
    /// It said when they landed, so it will say when they lift.
    phased: bool,
    travel: Vec2,
    offset: f32,
    /// (time, offset) as it went, for the speed when they let go.
    trail: Vec<(f64, f32)>,
    last: f64,
}

impl Gesture {
    /// This frame's events at `now`: `over` whether a gesture landing now is over the page
    /// with nothing on top; `shelf` which ways (left, right) a sideways scroller under the
    /// pointer can still go; `from` the page's offset as it settles. When fingers that
    /// swiped let go: where the page was and how fast it went, points per second.
    fn feed(&mut self, events: &[Event], now: f64, over: bool, shelf: Option<(bool, bool)>, from: f32) -> Option<(f32, f32)> {
        let mut let_go = None;
        for e in events {
            let Event::MouseWheel { unit: MouseWheelUnit::Point, delta, phase, modifiers, source } = e else { continue };
            match source {
                MouseWheelSource::Momentum => {
                    // The coasting after a swipe is the swipe's.
                    if self.owner == Owner::Ours {
                        self.last = now;
                    }
                    continue;
                }
                MouseWheelSource::Trackpad | MouseWheelSource::Unknown => {}
                _ => continue,
            }
            let landed = *phase == TouchPhase::Start;
            if landed || (!self.fingers && *phase == TouchPhase::Move) {
                let owner = if over && modifiers.is_none() { Owner::Deciding } else { Owner::Theirs };
                *self = Self { owner, fingers: true, phased: landed, ..Self::default() };
            }
            self.last = now;
            match phase {
                TouchPhase::Start | TouchPhase::Move => self.moved(*delta, now, shelf, from),
                TouchPhase::End | TouchPhase::Cancel => {
                    self.fingers = false;
                    if self.owner == Owner::Ours {
                        let_go = Some((self.offset, if *phase == TouchPhase::End { self.speed(now) } else { 0.0 }));
                    }
                }
            }
        }
        if self.fingers && now - self.last > if self.phased { LOST_PHASED } else { LOST } {
            self.fingers = false;
            if self.owner == Owner::Ours {
                let_go = Some((self.offset, 0.0));
            }
        }
        let_go
    }

    fn moved(&mut self, delta: Vec2, now: f64, shelf: Option<(bool, bool)>, from: f32) {
        match self.owner {
            Owner::Deciding => {
                self.travel += delta;
                if self.travel.length() < LOCK {
                    return;
                }
                let x = self.travel.x;
                let sideways = x.abs() >= STEEP * self.travel.y.abs();
                // Content moving left scrolls a shelf on to the right: one that still can keeps it.
                let shelf_takes = shelf.is_some_and(|(left, right)| if x < 0.0 { right } else { left });
                if sideways && !shelf_takes {
                    self.owner = Owner::Ours;
                    self.offset = from + x;
                    self.trail.push((now, self.offset));
                } else {
                    self.owner = Owner::Theirs;
                }
            }
            Owner::Ours => {
                self.offset += delta.x;
                self.trail.push((now, self.offset));
                self.trail.retain(|(t, _)| now - t <= 0.1);
            }
            Owner::Nobody | Owner::Theirs => {}
        }
    }

    fn speed(&self, now: f64) -> f32 {
        let Some(&(t, x)) = self.trail.iter().find(|(t, _)| now - t <= 0.1) else { return 0.0 };
        (self.offset - x) / ((now - t) as f32).max(1.0 / 60.0)
    }

    /// Where fingers swiping hold the page.
    fn dragging(&self) -> Option<f32> {
        (self.owner == Owner::Ours && self.fingers).then_some(self.offset)
    }

    /// Sideways scrolling this frame is the swipe's: shelves under the pointer don't move.
    fn swallows(&self, now: f64) -> bool {
        self.owner == Owner::Ours && (self.fingers || now - self.last < super::wheel::PAUSE)
    }
}

/// Whether a swipe let go at `offset`, going `speed`, goes on to the other page of a
/// `width` wide area: far enough, or flicked its way.
fn commits(offset: f32, speed: f32, width: f32) -> bool {
    let along = speed * offset.signum();
    offset.abs() >= 24.0 && (along > 400.0 || (offset.abs() >= width * 0.25 && along > -150.0))
}

/// The sideways scrollers shown in a frame: where, and which ways (left, right) each can go.
type Sideways = (u64, Vec<(Rect, (bool, bool))>);

fn sideways_id() -> egui::Id {
    egui::Id::unique("sideways-scrollers")
}

/// A sideways scroller (a shelf) shows over `rect` this frame, and which ways (left, right)
/// it can go from where it is now: a swipe begun over it that it can follow is its own.
pub(super) fn sideways_here(ctx: &egui::Context, rect: Rect, ways: (bool, bool)) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let (f, shown) = d.get_temp_mut_or_default::<Sideways>(sideways_id());
        if *f != frame {
            *f = frame;
            shown.clear();
        }
        shown.push((rect, ways));
    });
}

/// Which ways the sideways scroller at `pos` can go, as [`sideways_here`] last said: the
/// pages are sensed before they're drawn.
fn sideways_at(ctx: &egui::Context, pos: egui::Pos2) -> Option<(bool, bool)> {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let (f, shown) = d.get_temp_mut_or_default::<Sideways>(sideways_id());
        (*f + 1 >= frame).then(|| shown.iter().find(|(r, _)| r.contains(pos)).map(|&(_, ways)| ways)).flatten()
    })
}

/// Where page `p` draws, in `at` and showing within `clip`. The page a slide is bringing in
/// or taking away (not `shown`) looks the same but takes no input.
fn page_ui(ui: &mut Ui, p: &Page, at: Rect, clip: Rect, shown: bool) -> Ui {
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("carousel", p)).max_rect(at).layout(*ui.layout()));
    child.set_clip_rect(clip);
    if !shown {
        child.visuals_mut().disabled_alpha = 1.0;
        child.disable();
    }
    child
}

/// Home or the dashboard, whichever is shown, drawn by `draw` (`true`: the page shown):
/// with the other beside it while a swipe moves them or a slide settles, and the arrow
/// that slides to the other.
pub(super) fn carousel(app: &mut App, ui: &mut Ui, now: f64, draw: &mut dyn FnMut(&mut App, &mut Ui, &Page, bool)) {
    let rect = ui.available_rect_before_wrap();
    let width = rect.width().max(1.0);
    app.dash.width = width;
    let blocked = app.np_open || app.settings_open;
    let let_go = app.dash.sense(ui, rect, app.page_insets, blocked, now);
    if app.dash.gesture.dragging().is_some() {
        app.dash.settle = None;
    }
    if let Some((offset, speed)) = let_go {
        let offset = offset.clamp(-width, width);
        if commits(offset, speed, width) {
            app.slide_to(other(&app.page));
            // The page coming in was a page's width further on.
            app.dash.settle = Some((offset - offset.signum() * width, now));
        } else {
            app.dash.settle = Some((offset, now));
        }
    }
    if app.dash.gesture.swallows(now) {
        ui.ctx().input_mut(|i| i.smooth_scroll_delta.x = 0.0);
    }
    let x = app.dash.gesture.dragging().map_or_else(|| app.dash.settling(now), |d| d.clamp(-width, width));
    if x != 0.0 {
        ui.ctx().request_repaint();
    }
    let page = app.page.clone();
    let clip = rect.with_min_x(rect.left() - PAGE_MARGIN).intersect(ui.clip_rect());
    let mut show = |app: &mut App, ui: &mut Ui, p: &Page, at: Rect, shown: bool| {
        let page_clip = at.with_min_x(at.left() - PAGE_MARGIN).intersect(clip);
        app.dash.clip = Some(page_clip);
        let mut child = page_ui(ui, p, at, page_clip, shown);
        draw(app, &mut child, p, shown);
    };
    if x.abs() > 0.5 {
        show(app, ui, &other(&page), rect.translate(vec2(x - x.signum() * width, 0.0)), false);
    }
    show(app, ui, &page, rect.translate(vec2(x, 0.0)), true);
    if arrow(app, ui, rect) && app.dash.gesture.dragging().is_none() {
        app.slide_to(other(&page));
        // In from the right, as the arrow points.
        app.dash.settle = Some((width, now));
    }
    ui.advance_cursor_after_rect(rect);
}

/// The arrow at the page's right edge, over it: whether it was clicked.
fn arrow(app: &App, ui: &mut Ui, rect: Rect) -> bool {
    let r = Rect::from_center_size(pos2(rect.right() - 22.0, unobscured(rect, app.page_insets).center().y), vec2(26.0, 52.0));
    let label = if app.page == Page::Dashboard { crate::tr!("dashboard-to-home") } else { crate::tr!("dashboard-open") };
    let resp = ui.interact(r, ui.scope_id().with("dashboard-arrow"), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    ui.painter().rect_filled(r, 13.0, theme::glass(0.08 + 0.1 * h));
    widgets::icon_at(ui, r.center(), icon::CHEVRON_LEFT, 18.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
    widgets::focus_ring(ui, &resp, r, 13.0);
    resp.clicked()
}

/// The top bar's switch between YouTube Music and Spotify.
pub(super) fn service_switch(app: &mut App, ui: &mut Ui) {
    const H: f32 = 32.0;
    let services = [(Service::YouTube, "YouTube Music"), (Service::Spotify, "Spotify")];
    let names: Vec<_> = services.iter().map(|(_, n)| ui.painter().layout_no_wrap((*n).to_owned(), theme::semibold(13.0), Color32::PLACEHOLDER)).collect();
    let widths: Vec<f32> = names.iter().map(|g| g.size().x + 24.0).collect();
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 6.0, H), Sense::hover());
    ui.painter().rect_filled(rect, H / 2.0, theme::glass(0.08));
    let seg = |i: usize| Rect::from_min_size(pos2(rect.left() + 3.0 + widths[..i].iter().sum::<f32>(), rect.top() + 3.0), vec2(widths[i], H - 6.0));
    let on = theme::anim(ui.ctx(), "service-switch", if app.service == Service::Spotify { 1.0 } else { 0.0 }, 0.2);
    let knob = Rect::from_min_max(seg(0).min.lerp(seg(1).min, on), seg(0).max.lerp(seg(1).max, on));
    ui.painter().rect_filled(knob, (H - 6.0) / 2.0, theme::text());
    let now = ui.input(|i| i.time);
    for (i, ((service, name), galley)) in services.into_iter().zip(names).enumerate() {
        let r = seg(i);
        let resp = ui.interact(r, ui.scope_id().with(("service", i)), Sense::click());
        let resp = widgets::named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
        widgets::focus_ring(ui, &resp, r, r.height() / 2.0);
        let under = 1.0 - (on - i as f32).abs();
        let idle = if resp.hovered() { theme::text() } else { theme::text_dim() };
        ui.painter().galley(r.center() - galley.size() / 2.0, galley, theme::lerp_color(idle, theme::on_text(), under));
        if resp.clicked() {
            app.switch_service(service, now);
        }
    }
}

/// Spotify's logo in `r`: three arcs on a green disc.
pub(super) fn spotify_mark(ui: &Ui, r: Rect) {
    let (c, s) = (r.center(), r.width() / 32.0);
    ui.painter().circle_filled(c, 16.0 * s, SPOTIFY_GREEN);
    // Each arc: how far down, how wide each way, how much its ends drop, how thick.
    for (y, w, drop, thick) in [(-4.5, 9.5, 3.0, 2.6), (0.8, 7.8, 2.4, 2.2), (5.4, 6.0, 1.8, 1.8)] {
        let pts = (0..=12).map(|i| {
            let f = i as f32 / 6.0 - 1.0;
            c + vec2(f * w, y + drop * f * f) * s
        });
        ui.painter().add(egui::Shape::line(pts.collect(), egui::Stroke::new(thick * s, Color32::from_gray(12))));
    }
}

/// The sidebar while the app is for Spotify: your Spotify library (Liked songs, playlists,
/// albums, artists). A cover plays its item; the rest of the row opens a list's page, and
/// plays what has no fixed songs. `icon_x`: where the covers centre; `a`: how much of the
/// labels shows as the sidebar folds to a rail.
pub(super) fn sidebar_library(app: &mut App, ui: &mut Ui, icon_x: f32, a: f32) {
    if a > 0.0 {
        ui.label(egui::RichText::new(crate::tr!("dashboard-your-library")).font(theme::bold(15.0)).color(theme::with_alpha(theme::text(), a)));
        ui.add_space(10.0);
    }
    if matches!(*app.transfer.account.lock().unwrap(), Account::SignedOut) {
        if a > 0.0 {
            ui.multiply_opacity(a);
            ui.add(egui::Label::new(egui::RichText::new(crate::tr!("dashboard-spotify-sign-in")).color(theme::text_dim())).wrap());
            ui.add_space(8.0);
            if widgets::pill(ui, crate::tr!("transfer-go-settings"), None, false).clicked() {
                app.settings_tab = super::pages::SettingsTab::Connections;
                app.settings_page = true;
                app.actions.push(Action::Go(Page::Settings));
            }
        }
        return;
    }
    let items = match app.transfer.dashboard_library(&app.backend, false) {
        None => {
            ui.horizontal(|ui| {
                ui.add_space(icon_x - 8.0);
                widgets::loader(ui);
            });
            return;
        }
        Some(Err(e)) => {
            if a > 0.0 {
                ui.multiply_opacity(a);
                ui.add(egui::Label::new(egui::RichText::new(crate::tr!("dashboard-library-failed", error = e.as_str())).color(theme::text_dim())).wrap());
                ui.add_space(8.0);
                if widgets::pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
                    app.transfer.dashboard_library(&app.backend, true);
                }
            }
            return;
        }
        Some(Ok(items)) => items,
    };
    let accent = app.accent_color();
    let playing = app.spotify_playing().map(|(key, on)| (key.to_owned(), on));
    let resolving = app.dash_feed.resolving_key().map(str::to_owned);
    let open = match &app.page {
        Page::SpotifyList(uri) => Some(uri.clone()),
        _ => None,
    };
    let mut picked = None;
    let area = egui::ScrollArea::vertical().id_salt("sidebar-spotify").auto_shrink(false).min_scrolled_height(0.0);
    rows_in_view(ui, area, items.len(), 48.0, |ui, i| {
        let it = &items[i];
        let row = LibraryRow {
            icon_x,
            a,
            accent,
            active: playing.as_ref().filter(|(key, _)| *key == it.uri).map(|(_, on)| *on),
            resolving: resolving.as_deref() == Some(it.uri.as_str()),
            open: open.as_deref() == Some(it.uri.as_str()),
        };
        picked = library_row(ui, it, &row).or(picked.take());
    });
    if let Some(p) = picked {
        app.picked(p);
    }
}

/// How a library row shows, from the app.
struct LibraryRow {
    icon_x: f32,
    a: f32,
    accent: Color32,
    /// Playing from it: whether playing or paused.
    active: Option<bool>,
    resolving: bool,
    /// Its page is the one shown.
    open: bool,
}

/// A row of the Spotify library: its cover, which plays it, and its name.
fn library_row(ui: &mut Ui, it: &sp::Item, row: &LibraryRow) -> Option<Picked> {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let resp = widgets::named(resp, &it.name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let img = Rect::from_center_size(pos2(rect.left() + row.icon_x, rect.center().y), Vec2::splat(36.0));
    let play_label = if row.active == Some(true) { crate::tr!("player-pause-item", title = it.name.as_str()) } else { crate::tr!("dashboard-play-name", name = it.name.as_str()) };
    let thumb = ui.interact(img, resp.id.with("thumb"), Sense::click());
    let thumb = widgets::named(thumb, &play_label).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(&play_label);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || thumb.hovered(), 0.15);
    let here = if row.open { 0.08 } else { 0.0 };
    ui.painter().rect_filled(rect, theme::corner(8.0), theme::glass(here + 0.05 * h));
    widgets::focus_ring(ui, &resp, rect, theme::corner(8.0));
    paint_art(ui, &item(it), img, theme::thumb_radius(), 1.0, row.accent);
    let th = theme::anim_bool(ui.ctx(), thumb.id.with("h"), thumb.hovered() || thumb.has_focus(), 0.12);
    if row.resolving {
        ui.painter().rect_filled(img, theme::thumb_radius(), theme::shade(0.45));
        egui::Spinner::new().size(18.0).color(Color32::WHITE).paint_at(ui, Rect::from_center_size(img.center(), Vec2::splat(18.0)));
    } else if th > 0.0 {
        ui.painter().rect_filled(img, theme::thumb_radius(), theme::shade(0.5 * th));
        widgets::play_pause_glyph(ui, img.center(), 7.0, theme::with_alpha(Color32::WHITE, th), row.active == Some(true));
    }
    widgets::focus_ring(ui, &thumb, img, theme::thumb_radius());
    if row.a > 0.0 {
        let x = img.right() + 10.0;
        let w = rect.right() - x - 4.0;
        let title_c = theme::with_alpha(if row.active.is_some() { row.accent } else { theme::text() }, row.a);
        let title = widgets::galley(ui, &it.name, theme::semibold(13.5), title_c, w);
        ui.painter().galley(pos2(x, rect.top() + 7.0), title, title_c);
        if let Some(sub) = &it.subtitle {
            let dim = theme::with_alpha(theme::text_dim(), row.a);
            let sub = widgets::galley(ui, sub, theme::regular(12.0), dim, w);
            ui.painter().galley(pos2(x, rect.top() + 26.0), sub, dim);
        }
    }
    if resp.clicked() && opens(it.kind) {
        Some(Picked::Open(it.uri.clone(), Known { title: it.name.clone(), art: it.art.clone() }))
    } else if (thumb.clicked() || resp.clicked()) && !row.resolving {
        Some(if row.active.is_some() { Picked::Toggle } else { Picked::Play(it.uri.clone()) })
    } else {
        None
    }
}

/// Whether `kind` has a page of its own: a list whose songs stay the same. The rest play
/// from a click.
fn opens(kind: sp::ItemKind) -> bool {
    matches!(kind, sp::ItemKind::Playlist | sp::ItemKind::Album | sp::ItemKind::LikedSongs)
}

/// `n` rows, each `h` tall, in `area`: only those in view are laid out, by `row` (it gets
/// the row's index), the scroll as long as for all of them.
fn rows_in_view(ui: &mut Ui, area: egui::ScrollArea, n: usize, h: f32, mut row: impl FnMut(&mut Ui, usize)) -> egui::scroll_area::ScrollAreaOutput<()> {
    area.show_rows(ui, h, n, |ui, range| range.for_each(|i| row(ui, i)))
}

impl App {
    /// Home and the dashboard trade places, sliding. Going back to the one just left
    /// undoes the step rather than piling up history; the page doesn't fade in, and their
    /// feed isn't fetched again.
    fn slide_to(&mut self, to: Page) {
        let changed = self.page_changed;
        self.dash.switching = true;
        if self.back.last() == Some(&to) {
            self.back.pop();
            self.forward.push(std::mem::replace(&mut self.page, to));
            self.page_loaded();
        } else {
            self.go(to);
        }
        self.dash.switching = false;
        self.page_changed = changed;
    }
}

// ------------------------------------------------------------------ the page

struct Resolving {
    key: String,
    from: Option<usize>,
    rx: tokio::sync::mpsc::Receiver<sp::QueueUpdate>,
    started: bool,
}

/// What a list's card or row showed of it: its page shows it while its own loads.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Known {
    title: String,
    art: Option<String>,
}

/// What the dashboard keeps between frames.
#[derive(Default)]
pub(super) struct Feed {
    /// The facet picked: empty for all of it.
    facet: String,
    /// The facets last shown, kept while another one loads.
    facets: Vec<sp::Facet>,
    /// Ask again, once: the page was refreshed.
    pub(super) refresh: bool,
    /// The item whose songs are being found on YouTube Music to play.
    resolving: Option<Resolving>,
    /// The item last played from and its songs: it shows as playing while one of them is.
    played: Option<(String, Vec<String>)>,
    /// The lists opened, by URI, with the account and language they were seen in.
    known: std::collections::HashMap<String, ((u64, u64), Known)>,
    /// A list's page was just gone to: its songs are fetched again if they're old.
    pub(super) visit: bool,
}

impl Feed {
    fn resolving_key(&self) -> Option<&str> {
        self.resolving.as_ref().filter(|r| !r.started).map(|r| r.key.as_str())
    }

    /// The song of `key` it's about to play from.
    fn resolving_from(&self, key: &str) -> Option<usize> {
        self.resolving.as_ref().filter(|r| !r.started && r.key == key).and_then(|r| r.from)
    }
}

/// What the dashboard shows, whatever it comes from: the layout reads only this, and says
/// which item was picked by its `key`.
pub(super) struct View {
    pub chips: Vec<ViewChip>,
    pub tiles: Part<Vec<Item>>,
    pub shelves: Part<Vec<Shelf>>,
}

/// A part of the page that loads on its own.
pub(super) enum Part<T> {
    Loading,
    /// It couldn't be had: why.
    Failed(String),
    /// It needs signing in first (the library).
    SignIn,
    Shown(T),
}

pub(super) struct ViewChip {
    pub label: String,
    pub selected: bool,
    /// What picking it asks for; `None`: nothing (it's picked).
    pub key: Option<String>,
}

pub(super) struct Shelf {
    /// Keeps its scroll, its Show all and its arrival apart from the other shelves'.
    pub id: String,
    pub title: String,
    pub items: Vec<Item>,
}

/// A tile or a card.
pub(super) struct Item {
    pub title: String,
    pub subtitle: String,
    pub art: Option<Art>,
    /// Drawn on the accent where there's no art: Liked songs' heart.
    pub glyph: Option<char>,
    /// Its label band's colour; `None`: one turned from the accent.
    pub band: Option<Color32>,
    /// What it is to its source, handed back when it's played.
    pub key: String,
    /// A click opens its page, and its play button plays it; otherwise both play it.
    pub opens: bool,
}

/// A picture by its URL, and the part of it shown (UV).
pub(super) struct Art {
    pub url: String,
    pub crop: Rect,
}

/// What was picked on the page this frame.
#[derive(Debug, PartialEq)]
pub(super) enum Picked {
    Chip(String),
    Play(String),
    /// A list's song: the list plays from it.
    PlayFrom(String, sp::Pick),
    /// The item playing: pause or go on.
    Toggle,
    Open(String, Known),
    SignIn,
    Retry,
}

/// What the items need to know from the app this frame.
struct Shown<'a> {
    accent: Color32,
    /// The item playing from, and whether it's playing or paused.
    playing: Option<(&'a str, bool)>,
    resolving: Option<&'a str>,
}

impl Shown<'_> {
    fn active(&self, it: &Item) -> Option<bool> {
        self.playing.filter(|(key, _)| *key == it.key).map(|(_, on)| on)
    }

    fn resolving(&self, it: &Item) -> bool {
        self.resolving == Some(it.key.as_str())
    }
}

/// The dashboard from Spotify: its Home feed for the chips and shelves, the library (signed
/// in) for the tiles.
fn spotify_view(app: &mut App) -> View {
    let refresh = std::mem::take(&mut app.dash_feed.refresh);
    let home = app.transfer.dashboard_home(&app.backend, &app.dash_feed.facet, refresh);
    let signed_out = matches!(*app.transfer.account.lock().unwrap(), Account::SignedOut);
    let library = if signed_out { None } else { Some(app.transfer.dashboard_library(&app.backend, refresh)) };
    let feed = &mut app.dash_feed;
    if let Some(Ok(h)) = &home {
        feed.facets.clone_from(&h.facets);
    }
    let chips = feed.facets.iter().map(|f| ViewChip { label: f.label.clone(), selected: f.id == feed.facet, key: (f.id != feed.facet).then(|| f.id.clone()) }).collect();
    let shelves = part(home, |h| {
        h.sections
            .iter()
            .filter(|s| !s.items.is_empty())
            .map(|s| Shelf { id: format!("dashboard {} {}", feed.facet, s.uri), title: s.title.clone().unwrap_or_default(), items: s.items.iter().map(item).collect() })
            .collect()
    });
    let tiles = match library {
        None => Part::SignIn,
        Some(l) => part(l, |items| items.iter().take(TILES).map(item).collect()),
    };
    View { chips, tiles, shelves }
}

fn part<T, U>(r: sp::DashboardResult<T>, shown: impl FnOnce(&T) -> U) -> Part<U> {
    match r {
        None => Part::Loading,
        Some(Err(e)) => Part::Failed(e),
        Some(Ok(t)) => Part::Shown(shown(&t)),
    }
}

fn item(i: &sp::Item) -> Item {
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    Item {
        title: i.name.clone(),
        subtitle: i.subtitle.clone().unwrap_or_default(),
        art: i.art.clone().map(|url| Art { url, crop: whole }),
        glyph: (i.kind == sp::ItemKind::LikedSongs).then_some(icon::HEART),
        band: None,
        key: i.uri.clone(),
        opens: opens(i.kind),
    }
}

impl App {
    /// The Spotify item played from, while one of its songs is the current one: whether
    /// it's playing or paused.
    fn spotify_playing(&self) -> Option<(&str, bool)> {
        let current = self.current().map(|t| t.id.as_str())?;
        let (key, _) = self.dash_feed.played.as_ref().filter(|(_, ids)| ids.iter().any(|i| i == current))?;
        Some((key.as_str(), self.playing()))
    }

    fn play_spotify(&mut self, key: String, pick: Option<sp::Pick>) {
        self.drop_pending_play();
        let from = pick.as_ref().map(|p| p.offset);
        let rx = self.transfer.resolve_spotify_queue(&self.backend, key.clone(), pick);
        self.dash_feed.resolving = Some(Resolving { key, from, rx, started: false });
    }

    fn picked(&mut self, p: Picked) {
        match p {
            Picked::Chip(facet) => self.dash_feed.facet = facet,
            Picked::Play(key) => self.play_spotify(key, None),
            Picked::PlayFrom(key, pick) => self.play_spotify(key, Some(pick)),
            Picked::Toggle => self.actions.push(Action::TogglePlay),
            Picked::Open(key, known) => {
                let scope = self.transfer.dashboard_scope(&self.backend);
                self.dash_feed.known.retain(|_, (seen, _)| *seen == scope);
                self.dash_feed.known.insert(key.clone(), (scope, known));
                self.actions.push(Action::Go(Page::SpotifyList(key)));
            }
            Picked::SignIn => {
                self.settings_tab = super::pages::SettingsTab::Connections;
                self.settings_page = true;
                self.actions.push(Action::Go(Page::Settings));
            }
            Picked::Retry => self.dash_feed.refresh = true,
        }
    }

    /// A Spotify pick that hasn't started playing yet doesn't: its first songs would take
    /// the queue from what plays now. One already playing goes on filling the queue.
    pub(super) fn cancel_unstarted_spotify_resolve(&mut self) {
        if self.dash_feed.resolving_key().is_some() {
            self.cancel_spotify_resolve();
        }
    }

    pub(super) fn cancel_spotify_resolve(&mut self) {
        if let Some(r) = self.dash_feed.resolving.take()
            && r.started && self.queue.fill.as_ref().is_some_and(|f| f.id == r.key)
        {
            self.queue.fill = None;
        }
    }

    /// The app switched to `s`: its home, sliding over from the other's.
    pub(super) fn switch_service(&mut self, s: Service, now: f64) {
        let to = s.home();
        if self.page == to {
            return;
        }
        if paired(&self.page) {
            self.slide_to(to);
            // Spotify's comes in from the right, as the arrow brings it; YouTube Music's from the left.
            let w = self.dash.width;
            self.dash.settle = Some((if s == Service::Spotify { w } else { -w }, now));
        } else {
            self.go(to);
        }
    }

    pub(super) fn dashboard_resolved(&mut self) {
        let Some(mut r) = self.dash_feed.resolving.take() else { return };
        if r.started && !self.queue.fill.as_ref().is_some_and(|f| f.id == r.key) {
            return;
        }
        let update = match r.rx.try_recv() {
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                self.dash_feed.resolving = Some(r);
                return;
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => None,
            Ok(update) => Some(update),
        };
        match update {
            Some(sp::QueueUpdate::Tracks(mut tracks)) => {
                if !r.started && r.from.is_some() && tracks.first().is_some_and(|t| self.explicit_hidden(t)) {
                    return;
                }
                tracks.retain(|t| !self.explicit_hidden(t));
                if !tracks.is_empty() {
                    if r.started {
                        if let Some((_, ids)) = &mut self.dash_feed.played {
                            ids.extend(tracks.iter().map(|t| t.id.clone()));
                        }
                        self.append_spotify_queue(&r.key, tracks, true);
                    } else {
                        let ids = tracks.iter().map(|t| t.id.clone()).collect();
                        self.start_spotify_queue(&r.key, tracks);
                        self.dash_feed.played = Some((r.key.clone(), ids));
                        r.started = true;
                    }
                }
                self.dash_feed.resolving = Some(r);
                self.backend.wake();
                return;
            }
            Some(sp::QueueUpdate::Refused(why)) => {
                self.toast(why.to_string());
                // Where it went shows once the list is fetched again.
                if why == sp::Refused::Moved {
                    self.transfer.dashboard_list(&self.backend, &r.key, sp::Fetch::Now, false, false);
                }
            }
            Some(sp::QueueUpdate::Finished(Ok(()))) if !r.started => self.toast(crate::tr!("dashboard-play-none")),
            Some(sp::QueueUpdate::Finished(Ok(()))) => {}
            Some(sp::QueueUpdate::Finished(Err(e))) => self.toast(crate::tr!("dashboard-play-failed", error = e)),
            None => self.toast(crate::tr!("dashboard-play-stopped")),
        }
        if r.started {
            self.append_spotify_queue(&r.key, Vec::new(), false);
        }
    }
}

pub(super) fn page(app: &mut App, ui: &mut Ui, now: f64) {
    let view = spotify_view(app);
    let accent = app.accent_color();
    let shown = Shown { accent, playing: app.spotify_playing(), resolving: app.dash_feed.resolving_key() };
    let mut picks = Vec::new();
    header(ui, app.dash.clip.unwrap_or_else(|| ui.clip_rect()), accent);
    chips(ui, &view.chips, &mut picks);
    tile_grid(ui, &view.tiles, &shown, &mut picks);
    match &view.shelves {
        Part::Loading | Part::SignIn => widgets::skeleton(ui, now, 3, MIX),
        Part::Failed(e) => failed(ui, crate::tr!("dashboard-feed-failed"), e, &mut picks),
        Part::Shown(shelves) => {
            let mut tint = 0;
            for s in shelves {
                shelf(ui, s, tint, &shown, &mut picks);
                tint += s.items.len();
            }
        }
    }
    for p in picks {
        app.picked(p);
    }
}

/// The accent fading down from the top of the page, scrolling with it, across the page's
/// margin too (`clip`): right up to the sidebar.
fn header(ui: &Ui, clip: Rect, accent: Color32) {
    let top = ui.max_rect().top();
    let r = Rect::from_min_max(pos2(clip.left(), top), pos2(clip.right(), top + 360.0));
    let a = if theme::light() { 0.22 } else { 0.45 };
    let painter = ui.ctx().layer_painter(ui.layer_id()).with_clip_rect(clip);
    super::shell::vgradient(&painter, r, theme::with_alpha(accent, a), Color32::TRANSPARENT);
}

/// The chips, as many as fit on one line.
fn chips(ui: &mut Ui, chips: &[ViewChip], picks: &mut Vec<Picked>) {
    if chips.is_empty() {
        return;
    }
    ui.add_space(6.0);
    let g = arrive::group(ui, "dashboard-chips");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (i, c) in chips.iter().enumerate() {
            if widgets::chip_width(ui, &c.label, c.selected) > ui.available_width() {
                break;
            }
            if arrive::item(ui, g, i, 6.0, |ui| chip(ui, &c.label, c.selected)).clicked()
                && let Some(key) = &c.key
            {
                picks.push(Picked::Chip(key.clone()));
            }
        }
    });
}

/// Something that couldn't load: what, why, and a retry.
fn failed(ui: &mut Ui, what: &str, why: &str, picks: &mut Vec<Picked>) {
    ui.add_space(32.0);
    ui.label(egui::RichText::new(what).font(theme::bold(18.0)).color(theme::text()));
    ui.add_space(6.0);
    ui.add(egui::Label::new(egui::RichText::new(why).color(theme::text_dim())).wrap());
    ui.add_space(12.0);
    if widgets::pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
        picks.push(Picked::Retry);
    }
}

/// An item's picture in `rect`, `zoom` times as big inside it, or its glyph on the accent.
fn paint_art(ui: &Ui, it: &Item, rect: Rect, radius: f32, zoom: f32, accent: Color32) {
    match &it.art {
        Some(a) => {
            let uv = Rect::from_center_size(a.crop.center(), a.crop.size() / zoom);
            widgets::paint_remote(ui, &a.url, rect, radius, uv, Color32::WHITE);
        }
        None => {
            ui.painter().rect_filled(rect, radius, accent);
            if let Some(g) = it.glyph {
                widgets::icon_at(ui, rect.center(), g, (rect.height() * 0.4).min(28.0), theme::on_fill(accent));
            }
        }
    }
}

/// A round play button at `center`, `r` across each way and `alpha` of the way in, a
/// spinner while its songs are being found: whether it was clicked.
fn play_button(ui: &Ui, id: egui::Id, title: &str, center: egui::Pos2, (r, alpha): (f32, f32), accent: Color32, (playing, resolving): (bool, bool)) -> bool {
    let p = ui.interact(Rect::from_center_size(center, Vec2::splat(r * 2.0)), id, Sense::click());
    let label = if playing { crate::tr!("player-pause-item", title = title) } else { crate::tr!("player-play-item", title = title) };
    let p = widgets::named(p, &label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let ph = theme::anim_bool(ui.ctx(), p.id.with("h"), p.hovered(), 0.12);
    ui.painter().circle_filled(center, r + 1.5 * ph, theme::with_alpha(theme::lerp_color(accent, Color32::WHITE, 0.12 * ph), alpha));
    let ink = theme::with_alpha(theme::on_fill(accent), alpha);
    if resolving {
        egui::Spinner::new().size(r).color(ink).paint_at(ui, Rect::from_center_size(center, Vec2::splat(r)));
    } else {
        widgets::play_pause_glyph(ui, center, r * 0.42, ink, playing);
    }
    p.clicked()
}

/// A click on an item (`clicked`) or its play button (`play`). The button plays it, or
/// pauses or goes on with it while it's what's playing; the item opens its page, or does
/// the same as its button when it has none.
fn pick(it: &Item, clicked: bool, play: bool, shown: &Shown, picks: &mut Vec<Picked>) {
    if clicked && !play && it.opens {
        picks.push(Picked::Open(it.key.clone(), Known { title: it.title.clone(), art: it.art.as_ref().map(|a| a.url.clone()) }));
    } else if (clicked || play) && !shown.resolving(it) {
        picks.push(if shown.active(it).is_some() { Picked::Toggle } else { Picked::Play(it.key.clone()) });
    }
}

fn tile_grid(ui: &mut Ui, tiles: &Part<Vec<Item>>, shown: &Shown, picks: &mut Vec<Picked>) {
    ui.add_space(18.0);
    let gap = 8.0;
    let cols = if ui.available_width() >= 640.0 { 3 } else { 2 };
    let w = ((ui.available_width() - gap * (cols - 1) as f32) / cols as f32).floor();
    let tiles = match tiles {
        Part::Shown(t) => t,
        Part::Loading => {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                for _ in 0..TILES.div_ceil(cols) {
                    ui.horizontal(|ui| {
                        for _ in 0..cols {
                            let (r, _) = ui.allocate_exact_size(vec2(w, TILE_H), Sense::hover());
                            ui.painter().rect_filled(r, 6.0, theme::glass_panel(0.06));
                        }
                    });
                }
            });
            return;
        }
        Part::SignIn => {
            sign_in(ui, picks);
            return;
        }
        Part::Failed(e) => {
            ui.add(egui::Label::new(egui::RichText::new(crate::tr!("dashboard-library-failed", error = e.as_str())).color(theme::text_dim())).wrap());
            return;
        }
    };
    let g = arrive::group(ui, "dashboard-tiles");
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for (r, row) in tiles.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                for (k, it) in row.iter().enumerate() {
                    arrive::item(ui, g, r * cols + k, 10.0, |ui| tile(ui, it, vec2(w, TILE_H), shown, picks));
                }
            });
        }
    });
}

/// Where the tiles go, signed out of Spotify: the way to sign in.
fn sign_in(ui: &mut Ui, picks: &mut Vec<Picked>) {
    egui::Frame::new().fill(theme::glass(0.06)).corner_radius(10).inner_margin(egui::Margin::symmetric(18, 14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(crate::tr!("dashboard-spotify-sign-in")).color(theme::text())).wrap());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::pill(ui, crate::tr!("transfer-go-settings"), None, true).clicked() {
                    picks.push(Picked::SignIn);
                }
            });
        });
    });
}

/// A quick tile: its picture flush left, its name, and the playing bars on the one playing.
fn tile(ui: &mut Ui, it: &Item, size: Vec2, shown: &Shown, picks: &mut Vec<Picked>) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let resp = widgets::named(resp, &it.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), widgets::pointer_on(&resp), 0.15);
    let radius = (theme::card_radius() * 0.5).clamp(4.0, 8.0);
    ui.painter().rect_filled(rect, radius, theme::glass(0.08 + 0.08 * h));
    let art = Rect::from_min_size(rect.min, Vec2::splat(rect.height()));
    paint_art(ui, it, art, radius, 1.0, shown.accent);
    widgets::focus_ring(ui, &resp, rect, radius);
    let x = art.right() + 12.0;
    let name = widgets::galley(ui, &it.title, theme::bold(14.0), theme::text(), rect.right() - 52.0 - x);
    ui.painter().galley(pos2(x, rect.center().y - name.size().y / 2.0), name, theme::text());
    let (active, resolving) = (shown.active(it), shown.resolving(it));
    let center = pos2(rect.right() - 26.0, rect.center().y);
    let mut play_hit = false;
    if h > 0.01 || resolving {
        play_hit = play_button(ui, resp.id.with("play"), &it.title, center, (16.0, h.max(f32::from(u8::from(resolving)))), shown.accent, (active == Some(true), resolving));
    } else if let Some(playing) = active {
        widgets::equalizer(ui, Rect::from_center_size(center, Vec2::splat(16.0)), ui.input(|i| i.time), playing, shown.accent);
    }
    pick(it, resp.clicked(), play_hit, shown, picks);
}

/// The colour of a card's label band: the accent, turned round the colour wheel card by
/// card, dark enough for its name to read.
fn band(accent: Color32, n: usize) -> Color32 {
    let mut c = egui::ecolor::Hsva::from(accent);
    c.h = (c.h + n as f32 * 0.13).fract();
    c.s = c.s.clamp(0.5, 0.75);
    c.v = 0.52;
    c.a = 1.0;
    c.into()
}

/// A shelf of big cards under its title, with Show all laying every card out at once.
fn shelf(ui: &mut Ui, s: &Shelf, tint: usize, shown: &Shown, picks: &mut Vec<Picked>) {
    let (id, cards) = (s.id.as_str(), &s.items);
    let all_id = egui::Id::unique(("dashboard-all", id));
    let all = ui.ctx().data(|d| d.get_temp::<bool>(all_id)).unwrap_or(false);
    let more = all || cards.len() > widgets::shelf_visible(ui.available_width(), MIX, GAP);
    let action = more.then(|| if all { crate::tr!("dashboard-show-less") } else { crate::tr!("nav-show-all") });
    let g = arrive::group(ui, id);
    let ((l, r), toggled) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header_action(ui, &s.title, None, None, (!all).then(|| shelf_arrows(ui, id, false)), action, None));
    if toggled {
        ui.ctx().data_mut(|d| d.insert_temp(all_id, !all));
    }
    let mut cards_in = |ui: &mut Ui| {
        for (i, it) in cards.iter().enumerate() {
            let band = it.band.unwrap_or_else(|| band(shown.accent, tint + i));
            arrive::item(ui, g, 1 + i, 16.0, |ui| mix_card(ui, it, band, shown, picks));
        }
    };
    if all {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            cards_in(ui);
        });
    } else {
        h_scroll(ui, id, r as i32 - l as i32, cards.len(), MIX, GAP, |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            cards_in(ui);
        });
    }
}

/// A big card: its picture with a band of colour across the bottom bearing its name, and
/// two dim lines about it under it.
fn mix_card(ui: &mut Ui, it: &Item, band: Color32, shown: &Shown, picks: &mut Vec<Picked>) {
    let sub = widgets::galley_wrapped(ui, &it.subtitle, theme::regular(13.0), theme::text_dim(), MIX, 2);
    let (rect, resp) = ui.allocate_exact_size(vec2(MIX, MIX + 48.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let resp = widgets::named(resp, &it.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), widgets::pointer_on(&resp), 0.22);
    let radius = theme::card_radius().clamp(4.0, MIX / 4.0);
    let img = Rect::from_min_size(rect.min, Vec2::splat(MIX));
    paint_art(ui, it, img, radius, 1.0 + 0.04 * h * theme::hover_k(), shown.accent);
    let strip = Rect::from_min_max(pos2(img.left(), img.bottom() - (MIX * 0.24).round()), img.max);
    let r = radius.round() as u8;
    ui.painter().rect_filled(strip, CornerRadius { nw: 0, ne: 0, sw: r, se: r }, band);
    let ink = theme::on_fill(band);
    let name = widgets::galley(ui, &it.title, theme::bold(15.0), ink, MIX - 24.0);
    ui.painter().galley(pos2(strip.left() + 12.0, strip.center().y - name.size().y / 2.0), name, ink);
    widgets::focus_ring(ui, &resp, img, radius);
    // Its play button rises on hover, and stays up on what's playing or about to.
    let (active, resolving) = (shown.active(it), shown.resolving(it));
    let up = if active.is_some() || resolving { 1.0 } else { h };
    let mut play_hit = false;
    if up > 0.01 {
        let center = pos2(img.right() - 30.0, strip.top() - 28.0 + 8.0 * (1.0 - up));
        widgets::soft_shadow(ui, Rect::from_center_size(center + vec2(0.0, 4.0), Vec2::splat(44.0)), 22.0, 12.0, 0.35 * up);
        play_hit = play_button(ui, resp.id.with("play"), &it.title, center, (22.0, up), shown.accent, (active == Some(true), resolving));
    }
    ui.painter().galley(pos2(rect.left(), img.bottom() + 10.0), sub, theme::text_dim());
    pick(it, resp.clicked(), play_hit, shown, picks);
}

// ------------------------------------------------------------------ a list's page

/// A Spotify playlist's, album's or Liked Songs' own page: its cover and what it is, a big
/// play button, and its songs, the next page of them fetched as their end comes into view.
/// A song plays the list from it.
pub(super) fn list_page(app: &mut App, ui: &mut Ui, uri: &str, now: f64) {
    let when = if std::mem::take(&mut app.dash_feed.refresh) {
        sp::Fetch::Now
    } else if std::mem::take(&mut app.dash_feed.visit) {
        sp::Fetch::IfStale
    } else {
        sp::Fetch::IfMissing
    };
    let state = app.transfer.dashboard_list(&app.backend, uri, when, false, false);
    let accent = app.accent_color();
    let list = match &state.list {
        Some(Ok(l)) => Some(l.clone()),
        _ => None,
    };
    let scope = app.transfer.dashboard_scope(&app.backend);
    let head = list_item(uri, list.as_ref().map(|l| &l.info), app.dash_feed.known.get(uri), scope);
    let active = app.spotify_playing().filter(|(key, _)| *key == uri).map(|(_, on)| on);
    let from = app.dash_feed.resolving_from(uri);
    let album = uri.starts_with("spotify:album:");
    let mut picks = Vec::new();
    header(ui, ui.clip_rect(), accent);
    let starting_list = from.is_none() && app.dash_feed.resolving_key() == Some(uri);
    list_head(ui, &head, list.as_deref(), album, accent, (active, starting_list), &mut picks);
    ui.add_space(26.0);
    let mut more = false;
    match (&state.list, list) {
        (_, Some(list)) => {
            list_columns(ui, album);
            let height = crate::preset::active().app.row_look.height;
            rows_in_clip(ui, list.tracks.len(), height, |ui, i| {
                let t = &list.tracks[i];
                if list_row(ui, t, album, from == Some(t.offset), accent) && from != Some(t.offset) {
                    picks.push(Picked::PlayFrom(uri.to_owned(), sp::Pick::of(t)));
                }
            });
            if state.more {
                widgets::skeleton_rows(ui, now, 3);
            } else if let Some(e) = &state.more_failed {
                ui.add_space(16.0);
                ui.add(egui::Label::new(egui::RichText::new(crate::tr!("dashboard-more-failed", error = e.as_str())).color(theme::text_dim())).wrap());
                ui.add_space(8.0);
                if widgets::pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
                    app.transfer.dashboard_list(&app.backend, uri, sp::Fetch::IfMissing, true, true);
                }
            } else if list.tracks.is_empty() && list.next.is_none() {
                ui.add_space(16.0);
                ui.label(egui::RichText::new(crate::tr!("dashboard-list-empty")).color(theme::text_dim()));
            }
            more = list.next.is_some() && ui.cursor().top() < ui.clip_rect().bottom() + 600.0;
        }
        (Some(Err(e)), None) if !state.loading => failed(ui, crate::tr!("dashboard-list-failed"), e, &mut picks),
        _ => widgets::skeleton_rows(ui, now, 8),
    }
    if more {
        app.transfer.dashboard_list(&app.backend, uri, sp::Fetch::IfMissing, true, false);
    }
    for p in picks {
        app.picked(p);
    }
}

/// What a list's page heads with: its name and cover from its first page, or, until that's
/// in, from its card or row, if that was seen in the account and language now in `scope`.
fn list_item(uri: &str, info: Option<&sp::ListInfo>, known: Option<&((u64, u64), Known)>, scope: (u64, u64)) -> Item {
    let known = known.filter(|(seen, _)| *seen == scope).map(|(_, k)| k);
    let liked = uri == sp::LIKED_URI;
    let title = info.and_then(|i| i.name.clone()).or_else(|| known.map(|k| k.title.clone()));
    let title = title.unwrap_or_else(|| if liked { crate::tr!("transfer-liked-songs").to_owned() } else { String::new() });
    let art = info.and_then(|i| i.art.clone()).or_else(|| known.and_then(|k| k.art.clone()));
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    Item { title, subtitle: String::new(), art: art.map(|url| Art { url, crop: whole }), glyph: liked.then_some(icon::HEART), band: None, key: uri.to_owned(), opens: true }
}

/// `n` rows, each `h` tall, in the page's own scroll: only those in view are laid out, by
/// `row` (it gets the row's index), the page as long as for all of them.
fn rows_in_clip(ui: &mut Ui, n: usize, h: f32, mut row: impl FnMut(&mut Ui, usize)) {
    let gap = ui.spacing().item_spacing.y;
    let step = h + gap;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), (n as f32 * step - gap).max(0.0)), Sense::hover());
    let clip = ui.clip_rect();
    let first = (((clip.top() - rect.top()) / step).floor().max(0.0) as usize).min(n);
    let last = (((clip.bottom() - rect.top()) / step).ceil().max(0.0) as usize).min(n);
    for i in first..last.max(first) {
        let at = Rect::from_min_size(pos2(rect.left(), rect.top() + i as f32 * step), vec2(rect.width(), h));
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("row", i)).max_rect(at).layout(egui::Layout::top_down(egui::Align::Min)));
        row(&mut child, i);
    }
}

/// A list page's header: its cover, what it is, its name, who made it and how many songs
/// it has, and its big play button (`active`: playing from it, playing or paused; and
/// whether it's about to play from its start).
fn list_head(ui: &mut Ui, head: &Item, list: Option<&sp::Listing>, album: bool, accent: Color32, (active, resolving): (Option<bool>, bool), picks: &mut Vec<Picked>) {
    let look = crate::preset::active();
    ui.add_space(18.0);
    ui.horizontal_top(|ui| {
        let (img, _) = ui.allocate_exact_size(Vec2::splat(232.0), Sense::hover());
        let [sy, sb, sa] = look.app.header_art_shadow.unwrap_or([0.0, 40.0, 0.5]);
        widgets::soft_shadow(ui, img.translate(vec2(0.0, sy)), 10.0, sb, sa);
        paint_art(ui, head, img, theme::card_radius() + 2.0, 1.0, accent);
        ui.add_space(26.0);
        ui.vertical(|ui| {
            ui.add_space(24.0);
            ui.set_max_width(ui.available_width().min(760.0));
            let kind = if album { crate::tr!("ui-album") } else { crate::tr!("transfer-playlist") };
            ui.label(egui::RichText::new(kind.to_uppercase()).font(theme::semibold(12.0)).color(theme::text_dim()));
            ui.label(egui::RichText::new(&head.title).font(theme::weighted(look.app.header_title_weight, look.app.header_title_px)).color(theme::text()));
            ui.add_space(2.0);
            if let Some(list) = list {
                let count = crate::tr!("status-songs", count = list.total as u64);
                let line = match &list.info.byline {
                    Some(by) => format!("{by} • {count}"),
                    None => count,
                };
                ui.label(egui::RichText::new(line).font(theme::regular(15.0)).color(theme::text_dim()));
                if let Some(d) = &list.info.description {
                    ui.add_space(6.0);
                    ui.label(widgets::galley_wrapped(ui, d, theme::regular(13.5), theme::text_dim(), ui.available_width(), 2));
                }
            }
            ui.add_space(16.0);
            let (r, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
            widgets::soft_shadow(ui, r.translate(vec2(0.0, 4.0)), 28.0, 12.0, 0.35);
            if play_button(ui, ui.scope_id().with(("list-play", &head.key)), &head.title, r.center(), (28.0, 1.0), accent, (active == Some(true), resolving)) && !resolving {
                picks.push(if active.is_some() { Picked::Toggle } else { Picked::Play(head.key.clone()) });
            }
        });
    });
}

/// Where a song row's parts go across `rect`: the number's centre, the title (after the
/// cover, if `thumb`) and how wide it goes, the album if it has a column and there's room,
/// and the right edge of the length.
struct Cols {
    num: f32,
    title: f32,
    title_w: f32,
    album: Option<f32>,
    right: f32,
}

/// The length's room, ending at `Cols::right`.
const LENGTH_W: f32 = 62.0;

fn cols(rect: Rect, pad: f32, thumb: Option<f32>, album: bool) -> Cols {
    let num = rect.left() + pad + 12.0;
    let title = rect.left() + pad + 36.0 + thumb.map_or(0.0, |t| t + 12.0);
    let right = rect.right() - pad - 8.0;
    let avail = right - LENGTH_W - title;
    let album = (album && avail > 520.0).then_some(title + avail * 0.6);
    Cols { num, title, title_w: if album.is_some() { avail * 0.55 } else { avail }, album, right }
}

/// The names of a list's columns, over its songs. An album's songs have no covers or album.
fn list_columns(ui: &mut Ui, album: bool) {
    let rl = &crate::preset::active().app.row_look;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let thumb = (!album).then_some(rl.thumb_px);
    let c = cols(rect, rl.pad, thumb, !album);
    let (font, dim, cy) = (theme::regular(13.0), theme::text_dim(), rect.center().y);
    let p = ui.painter();
    p.text(pos2(c.num, cy), egui::Align2::CENTER_CENTER, "#", font.clone(), dim);
    p.text(pos2(c.title - thumb.map_or(0.0, |t| t + 12.0), cy), egui::Align2::LEFT_CENTER, crate::tr!("ui-title"), font.clone(), dim);
    if let Some(x) = c.album {
        p.text(pos2(x, cy), egui::Align2::LEFT_CENTER, crate::tr!("ui-album"), font.clone(), dim);
    }
    p.text(pos2(c.right, cy), egui::Align2::RIGHT_CENTER, crate::tr!("ui-duration"), font, dim);
    p.hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1.0, theme::glass(0.1)));
    ui.add_space(6.0);
}

/// A song of a list: its number, cover, title and artists, album and length; a spinner on
/// it while the list is about to play from it. Whether it was clicked.
fn list_row(ui: &mut Ui, t: &sp::ListedTrack, album: bool, resolving: bool, accent: Color32) -> bool {
    let rl = &crate::preset::active().app.row_look;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), rl.height), Sense::click());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let resp = widgets::named(resp, &t.track.name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), widgets::pointer_on(&resp), 0.15);
    if h > 0.0 {
        widgets::fill_rounded(ui, rect, rl.radius, theme::glass(rl.hover * h));
    }
    widgets::focus_ring(ui, &resp, rect, rl.radius);
    let thumb = (!album).then_some(rl.thumb_px);
    let c = cols(rect, rl.pad, thumb, !album);
    let cy = rect.center().y;
    let dim = theme::with_alpha(theme::text_dim(), rl.byline_alpha);
    let slot = pos2(c.num, cy);
    if resolving {
        egui::Spinner::new().size(16.0).color(accent).paint_at(ui, Rect::from_center_size(slot, Vec2::splat(16.0)));
    } else if h > 0.5 {
        widgets::play_triangle(ui, slot, 6.0, theme::text());
    } else {
        ui.painter().text(slot, egui::Align2::CENTER_CENTER, (t.offset + 1).to_string(), theme::regular(14.0), dim);
    }
    if let Some(px) = thumb {
        let img = Rect::from_min_size(pos2(c.title - px - 12.0, cy - px / 2.0), Vec2::splat(px));
        let radius = rl.thumb_radius.unwrap_or_else(theme::thumb_radius);
        match &t.track.art {
            Some(url) => widgets::paint_remote(ui, url, img, radius, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE),
            None => {
                ui.painter().rect_filled(img, radius, theme::glass_panel(0.07));
            }
        }
    }
    let title_c = if resolving { accent } else { theme::text() };
    widgets::text_at(ui, pos2(c.title, cy - 18.0), &t.track.name, theme::semibold(14.5), title_c, c.title_w);
    widgets::text_at(ui, pos2(c.title, cy + 2.0), &t.track.artist_line(), theme::regular(13.0), dim, c.title_w);
    if let (Some(x), Some(name)) = (c.album, &t.album) {
        widgets::text_at(ui, pos2(x, cy - 9.0), name, theme::regular(13.5), dim, c.right - LENGTH_W - x - 10.0);
    }
    if let Some(d) = t.track.duration {
        widgets::digits_at(ui, pos2(c.right, cy), &super::fmt_time(d), theme::regular(13.0), dim);
    }
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Modifiers;

    const W: f32 = 800.0;

    fn pad(phase: TouchPhase, dx: f32, dy: f32) -> Event {
        Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(dx, dy), phase, modifiers: Modifiers::NONE, source: MouseWheelSource::Trackpad }
    }

    /// Fingers landing at 0 s, moving by `moves` 16 ms apart, then lifting: where it let go,
    /// and whether that went on to the other page.
    fn swipe(g: &mut Gesture, over: bool, shelf: Option<(bool, bool)>, moves: &[(f32, f32)]) -> Option<bool> {
        g.feed(&[pad(TouchPhase::Start, 0.0, 0.0)], 0.0, over, shelf, 0.0);
        let mut t = 0.0;
        for &(dx, dy) in moves {
            t += 0.016;
            assert_eq!(g.feed(&[pad(TouchPhase::Move, dx, dy)], t, over, shelf, 0.0), None);
        }
        g.feed(&[pad(TouchPhase::End, 0.0, 0.0)], t + 0.016, over, shelf, 0.0).map(|(offset, speed)| commits(offset, speed, W))
    }

    #[test]
    fn a_sideways_swipe_moves_the_page_and_goes_on_when_far_or_fast_enough() {
        let mut g = Gesture::default();
        g.feed(&[pad(TouchPhase::Start, 0.0, 0.0)], 0.0, true, None, 0.0);
        g.feed(&[pad(TouchPhase::Move, -30.0, 1.0)], 0.016, true, None, 0.0);
        assert_eq!(g.dragging(), Some(-30.0), "the page follows the fingers");
        // Far: over a third of the way, then held still before letting go.
        let mut far = vec![(-10.0, 0.0); 30];
        far.extend([(0.0, 0.0); 8]);
        assert_eq!(swipe(&mut g, true, None, &far), Some(true));
        // A flick: short but quick.
        assert_eq!(swipe(&mut g, true, None, &[(-20.0, 0.0), (-20.0, 0.0)]), Some(true));
        // Short and slow: back where it was.
        assert_eq!(swipe(&mut g, true, None, &[(-2.0, 0.0); 15]), Some(false));
        // Out and back again: stays.
        let mut out_back = vec![(-15.0, 0.0); 16];
        out_back.extend([(15.0, 0.0); 12]);
        assert_eq!(swipe(&mut g, true, None, &out_back), Some(false));
    }

    #[test]
    fn scrolling_up_and_down_or_off_the_page_is_not_a_swipe() {
        let mut g = Gesture::default();
        assert_eq!(swipe(&mut g, true, None, &[(-3.0, 20.0); 10]), None);
        assert_eq!(g.dragging(), None);
        assert_eq!(swipe(&mut g, false, None, &[(-30.0, 0.0); 10]), None);
    }

    #[test]
    fn a_shelf_that_can_still_scroll_that_way_keeps_the_swipe_and_one_at_its_end_does_not() {
        let mut g = Gesture::default();
        // Content moving left scrolls the shelf on to the right.
        assert_eq!(swipe(&mut g, true, Some((false, true)), &[(-30.0, 0.0); 10]), None);
        assert_eq!(swipe(&mut g, true, Some((true, false)), &[(-30.0, 0.0); 10]), Some(true));
        // And swallows nothing it doesn't own.
        swipe(&mut g, true, Some((false, true)), &[(-30.0, 0.0); 3]);
        assert!(!g.swallows(1.0));
    }

    #[test]
    fn a_mouse_wheel_or_the_coasting_after_another_gesture_never_swipes() {
        let mut g = Gesture::default();
        let wheel = Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(-5.0, 0.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Wheel };
        let coast = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(-50.0, 0.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Momentum };
        for t in 0..10 {
            assert_eq!(g.feed(&[wheel.clone(), coast.clone()], f64::from(t) * 0.016, true, None, 0.0), None);
        }
        assert_eq!(g.dragging(), None);
        assert!(!g.swallows(0.2));
    }

    #[test]
    fn the_coasting_after_a_swipe_stays_the_swipes() {
        let mut g = Gesture::default();
        assert_eq!(swipe(&mut g, true, None, &[(-30.0, 0.0); 10]), Some(true));
        let coast = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(-40.0, 0.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Momentum };
        g.feed(&[coast], 0.3, true, None, 0.0);
        assert!(g.swallows(0.31), "shelves under the pointer don't scroll on with it");
        assert!(!g.swallows(1.0));
    }

    const PAGE: Rect = Rect::from_min_max(egui::Pos2::ZERO, pos2(W, 600.0));

    fn frame(ctx: &egui::Context, time: f64, events: Vec<Event>, draw: impl FnMut(&mut Ui)) {
        let raw = egui::RawInput { screen_rect: Some(PAGE), time: Some(time), events, ..Default::default() };
        ctx.run_ui(raw, draw).textures_delta.clear();
    }

    #[test]
    fn a_swipe_over_the_search_field_on_the_glass_top_bar_leaves_the_page_be() {
        // The glass top bar, with the search field on it, over the page's top 60 points.
        for (at, swipes) in [(pos2(400.0, 30.0), false), (pos2(400.0, 300.0), true)] {
            let (ctx, mut slide) = (egui::Context::default(), Slide::default());
            let mut t = 0.0;
            for events in [vec![Event::PointerMoved(at)], vec![pad(TouchPhase::Start, 0.0, 0.0)], vec![pad(TouchPhase::Move, -30.0, 0.0)]] {
                frame(&ctx, t, events, |ui| {
                    slide.sense(ui, PAGE, [60.0, 0.0], false, t);
                });
                t += 0.016;
            }
            assert_eq!(slide.gesture.dragging().is_some(), swipes, "swiping at {at:?}");
        }
    }

    /// A row of 20 cards that scrolls sideways, below the page's top, with the page's swipes
    /// sensed as the carousel does: before the page is drawn. `nudge`: its arrows pressed.
    fn row_frame(ctx: &egui::Context, slide: &mut Slide, time: f64, events: Vec<Event>, nudge: i32) {
        frame(ctx, time, events, |ui| {
            slide.sense(ui, PAGE, [0.0, 0.0], false, time);
            ui.add_space(100.0);
            widgets::h_scroll(ui, "row", nudge, 20, 100.0, 10.0, |ui| {
                for _ in 0..20 {
                    ui.allocate_exact_size(vec2(100.0, 150.0), Sense::click());
                }
            });
        });
    }

    const OFF_ROW: egui::Pos2 = pos2(400.0, 500.0);
    const ON_ROW: egui::Pos2 = pos2(300.0, 170.0);

    #[test]
    fn a_swipe_begun_as_the_pointer_reaches_a_row_that_can_scroll_is_the_rows() {
        for (at, swipes) in [(ON_ROW, false), (OFF_ROW, true)] {
            let (ctx, mut slide) = (egui::Context::default(), Slide::default());
            row_frame(&ctx, &mut slide, 0.0, vec![Event::PointerMoved(OFF_ROW)], 0);
            row_frame(&ctx, &mut slide, 0.016, vec![], 0);
            // The pointer gets there, the fingers land and go past deciding, all in one frame.
            row_frame(&ctx, &mut slide, 0.032, vec![Event::PointerMoved(at), pad(TouchPhase::Start, 0.0, 0.0), pad(TouchPhase::Move, -30.0, 0.0)], 0);
            assert_eq!(slide.gesture.dragging().is_some(), swipes, "swiping at {at:?}");
        }
    }

    #[test]
    fn a_row_gliding_back_to_its_start_keeps_a_swipe_its_way_until_it_gets_there() {
        for gliding in [true, false] {
            let (ctx, mut slide) = (egui::Context::default(), Slide::default());
            row_frame(&ctx, &mut slide, 0.0, vec![Event::PointerMoved(OFF_ROW)], 0);
            if gliding {
                // On a page, then its back arrow pressed.
                row_frame(&ctx, &mut slide, 0.016, vec![], 1);
                for t in 1..4 {
                    row_frame(&ctx, &mut slide, f64::from(t), vec![], 0);
                }
                row_frame(&ctx, &mut slide, 4.0, vec![], -1);
            } else {
                row_frame(&ctx, &mut slide, 4.0, vec![], 0);
            }
            // Content moving right: the row scrolls back towards its start, if it isn't there.
            row_frame(&ctx, &mut slide, 4.016, vec![Event::PointerMoved(ON_ROW), pad(TouchPhase::Start, 0.0, 0.0), pad(TouchPhase::Move, 30.0, 0.0)], 0);
            assert_eq!(slide.gesture.dragging().is_some(), !gliding, "gliding: {gliding}");
        }
    }

    #[test]
    fn a_long_library_lays_out_only_the_rows_in_view_and_scrolls_as_far_as_all_of_them() {
        let n = 5000;
        for scrolled in [0.0, 100_000.0] {
            let ctx = egui::Context::default();
            let (mut laid, mut out) = (Vec::new(), None);
            frame(&ctx, 0.0, vec![], |ui| {
                laid.clear();
                let area = egui::ScrollArea::vertical().vertical_scroll_offset(scrolled).auto_shrink(false);
                let o = rows_in_view(ui, area, n, 48.0, |ui, i| laid.push((i, ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::click()).0)));
                out = Some((o.content_size.y, o.inner_rect, ui.spacing().item_spacing.y));
            });
            let (content, view, gap) = out.unwrap();
            assert_eq!(content, n as f32 * 48.0 + (n - 1) as f32 * gap);
            assert!(laid.len() <= 600 / 48 + 3, "{} rows laid out", laid.len());
            for &(i, r) in &laid {
                assert!((r.top() - (view.top() - scrolled + i as f32 * (48.0 + gap))).abs() < 0.5, "row {i} at {r:?}");
            }
            assert!(laid[0].1.top() <= view.top() && laid[laid.len() - 1].1.bottom() >= view.bottom(), "the rows laid out fill {view:?}");
        }
    }

    /// What `draw` picks over frames that move the pointer to `at`, rest there (its hover
    /// controls come in) and click; `draw` is given where it starts and says what it picked.
    fn click(at: impl Fn(egui::Pos2) -> egui::Pos2, mut draw: impl FnMut(&mut Ui) -> Option<Picked>) -> Vec<Picked> {
        let ctx = egui::Context::default();
        let mut picks = Vec::new();
        let origin = std::cell::Cell::new(egui::Pos2::ZERO);
        let mut run = |t: f64, events: Vec<Event>, picks: &mut Vec<Picked>| {
            frame(&ctx, t, events, |ui| {
                origin.set(ui.cursor().min);
                picks.extend(draw(ui));
            });
        };
        run(0.0, vec![], &mut picks);
        let at = at(origin.get());
        let press = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        run(0.1, vec![Event::PointerMoved(at)], &mut picks);
        for t in 1..6 {
            run(0.1 + 0.1 * f64::from(t), vec![], &mut picks);
        }
        run(0.8, vec![press(true)], &mut picks);
        run(0.85, vec![press(false)], &mut picks);
        picks
    }

    fn sp_item(kind: sp::ItemKind, uri: &str) -> sp::Item {
        sp::Item { uri: uri.to_owned(), kind, name: "Night Drive".to_owned(), subtitle: Some("Someone".to_owned()), art: None }
    }

    const PLAYLIST: &str = "spotify:playlist:0000000000000000000001";

    fn opened(uri: &str) -> Picked {
        Picked::Open(uri.to_owned(), Known { title: "Night Drive".to_owned(), art: None })
    }

    #[test]
    fn a_library_rows_cover_plays_it_and_the_rest_of_the_row_opens_its_page() {
        let row = LibraryRow { icon_x: 26.0, a: 1.0, accent: Color32::RED, active: None, resolving: false, open: false };
        let on_cover = |o: egui::Pos2| o + vec2(26.0, 24.0);
        let on_name = |o: egui::Pos2| o + vec2(120.0, 14.0);
        let playlist = sp_item(sp::ItemKind::Playlist, PLAYLIST);
        assert_eq!(click(on_cover, |ui| library_row(ui, &playlist, &row)), [Picked::Play(PLAYLIST.to_owned())]);
        assert_eq!(click(on_name, |ui| library_row(ui, &playlist, &row)), [opened(PLAYLIST)]);
        // Playing from it: its cover pauses it; its name still opens it.
        let playing = LibraryRow { active: Some(true), ..row };
        assert_eq!(click(on_cover, |ui| library_row(ui, &playlist, &playing)), [Picked::Toggle]);
        assert_eq!(click(on_name, |ui| library_row(ui, &playlist, &playing)), [opened(PLAYLIST)]);
        // An artist has no list of songs of its own: all of its row plays it.
        let artist = sp_item(sp::ItemKind::Artist, "spotify:artist:0000000000000000000002");
        assert_eq!(click(on_name, |ui| library_row(ui, &artist, &row)), [Picked::Play(artist.uri.clone())]);
    }

    #[test]
    fn a_cards_or_tiles_click_opens_its_page_and_its_play_button_plays_it() {
        fn draw<'a>(it: &'a Item, tile_not_card: bool) -> impl FnMut(&mut Ui) -> Option<Picked> + 'a {
            move |ui| {
                let shown = Shown { accent: Color32::RED, playing: None, resolving: None };
                let mut picks = Vec::new();
                if tile_not_card {
                    tile(ui, it, vec2(300.0, TILE_H), &shown, &mut picks);
                } else {
                    mix_card(ui, it, Color32::DARK_BLUE, &shown, &mut picks);
                }
                picks.pop()
            }
        }
        let card_play = |o: egui::Pos2| o + vec2(MIX - 30.0, MIX - (MIX * 0.24).round() - 28.0);
        let tile_play = |o: egui::Pos2| o + vec2(300.0 - 26.0, TILE_H / 2.0);
        let middle = |o: egui::Pos2| o + vec2(60.0, 40.0);
        let playlist = item(&sp_item(sp::ItemKind::Playlist, PLAYLIST));
        for tile_not_card in [false, true] {
            let play = if tile_not_card { tile_play } else { card_play };
            assert_eq!(click(middle, draw(&playlist, tile_not_card)), [opened(PLAYLIST)], "tile: {tile_not_card}");
            assert_eq!(click(play, draw(&playlist, tile_not_card)), [Picked::Play(PLAYLIST.to_owned())], "tile: {tile_not_card}");
        }
        // A radio's songs change each time: it plays from a click anywhere on it.
        let radio = item(&sp_item(sp::ItemKind::Station, "spotify:station:artist:0000000000000000000003"));
        assert_eq!(click(middle, draw(&radio, false)), [Picked::Play(radio.key.clone())]);
    }

    #[test]
    fn a_lists_page_shows_its_cards_name_only_from_the_account_and_language_it_was_seen_in() {
        let seen = ((1, 1), Known { title: "Night Drive".to_owned(), art: Some("https://example.invalid/old".to_owned()) });
        let head = list_item(PLAYLIST, None, Some(&seen), (1, 1));
        assert_eq!((head.title.as_str(), head.art.map(|a| a.url)), ("Night Drive", Some("https://example.invalid/old".to_owned())));
        for scope in [(2, 1), (1, 2)] {
            let head = list_item(PLAYLIST, None, Some(&seen), scope);
            assert_eq!((head.title.as_str(), head.art.is_none()), ("", true), "scope {scope:?}");
        }
        // Its own first page wins either way.
        let info = sp::ListInfo { name: Some("Fetched".to_owned()), ..Default::default() };
        assert_eq!(list_item(PLAYLIST, Some(&info), Some(&seen), (2, 1)).title, "Fetched");
    }

    #[test]
    fn a_spotify_lists_page_puts_the_app_in_spotify_as_the_dashboard_does() {
        assert_eq!(service_of(&Page::SpotifyList(PLAYLIST.to_owned())), Some(Service::Spotify));
        assert_eq!(service_of(&Page::Dashboard), Some(Service::Spotify));
        assert_eq!(service_of(&Page::Home), Some(Service::YouTube));
        assert_eq!(service_of(&Page::Explore), None);
    }

    #[test]
    fn a_long_lists_page_lays_out_only_the_songs_in_view_and_is_as_long_as_all_of_them() {
        let n = 5000;
        for scrolled in [0.0, 100_000.0] {
            let ctx = egui::Context::default();
            let (mut laid, mut out) = (Vec::new(), None);
            frame(&ctx, 0.0, vec![], |ui| {
                laid.clear();
                let area = egui::ScrollArea::vertical().vertical_scroll_offset(scrolled).auto_shrink(false);
                let o = area.show(ui, |ui| {
                    ui.add_space(300.0);
                    rows_in_clip(ui, n, 56.0, |ui, i| laid.push((i, ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click()).0)));
                    ui.cursor().top()
                });
                out = Some((o.content_size.y, o.inner_rect, ui.spacing().item_spacing.y, o.inner));
            });
            let (content, view, gap, end) = out.unwrap();
            assert!(content >= 300.0 + n as f32 * (56.0 + gap) - gap, "content {content}");
            assert!(laid.len() <= 600 / 56 + 3, "{} rows laid out", laid.len());
            let page_top = view.top() - scrolled;
            for &(i, r) in &laid {
                assert!((r.top() - (page_top + 300.0 + i as f32 * (56.0 + gap))).abs() < 1.0, "row {i} at {r:?}");
            }
            assert!(laid[0].1.top() <= view.top().max(page_top + 300.0) && laid[laid.len() - 1].1.bottom() + gap >= view.bottom(), "the rows laid out fill {view:?}");
            // What follows the songs, the next page's trigger with it, comes after all of them.
            assert!(end >= page_top + 300.0 + n as f32 * (56.0 + gap) - gap, "ends at {end}");
        }
    }

    #[test]
    fn the_page_sliding_away_takes_no_clicks_and_looks_the_same() {
        use std::cell::Cell;
        for shown in [true, false] {
            let ctx = egui::Context::default();
            let (chip, clicked, opacity) = (Cell::new(Rect::NOTHING), Cell::new(false), Cell::new(0.0));
            let run = |t, events| {
                frame(&ctx, t, events, |ui| {
                    let at = ui.max_rect();
                    let mut page = page_ui(ui, &Page::Home, at, at, shown);
                    let r = page.button("Chill");
                    chip.set(r.rect);
                    clicked.set(clicked.get() || r.clicked());
                    opacity.set(page.opacity());
                });
            };
            run(0.0, vec![]);
            let at = chip.get().center();
            let press = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            run(0.1, vec![Event::PointerMoved(at), press(true)]);
            run(0.2, vec![press(false)]);
            run(0.3, vec![]);
            assert_eq!(clicked.get(), shown, "shown: {shown}");
            assert_eq!(opacity.get(), 1.0, "shown: {shown}");
        }
    }
}
