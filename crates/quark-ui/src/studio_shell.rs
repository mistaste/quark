//! Compact Finder-inspired native archive shell. Geometry follows the
//! supplied reference; all displayed records come from the real UI model.
use super::*;
use gpui::{rgba, svg, AnyElement, FontWeight};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum StudioPage {
    Create,
    Open,
    #[default]
    Recent,
    Operations,
    History,
    Archive,
    Settings,
}

impl StudioPage {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Create => crate::i18n::tr(crate::i18n::Key::K098),
            Self::Open => crate::i18n::tr(crate::i18n::Key::K100),
            Self::Recent => crate::i18n::tr(crate::i18n::Key::K102),
            Self::Operations => crate::i18n::tr(crate::i18n::Key::K104),
            Self::History => crate::i18n::tr(crate::i18n::Key::K106),
            Self::Archive => crate::i18n::tr(crate::i18n::Key::K110),
            Self::Settings => crate::i18n::tr(crate::i18n::Key::K108),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum StudioView {
    #[default]
    Grid,
    List,
    Columns,
    Gallery,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StudioSheet {
    Extract,
    Verify,
    Preview,
    Cancel,
    Result,
    Create,
    Actions,
    ViewModes,
    Arrange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ColumnIntent {
    pub(super) job: JobId,
    pub(super) generation: u64,
    pub(super) session: SessionId,
    pub(super) folder: FolderId,
    pub(super) target: RowTarget,
}
impl ColumnIntent {
    pub(super) fn index(self, job: JobId, generation: u64, page: &BrowserPage) -> Option<usize> {
        if self.job != job
            || self.generation != generation
            || page.session != self.session
            || page.location != Location::Folder(self.folder)
            || page.offset != 0
        {
            return None;
        }
        page.rows.iter().position(|row| row.target == self.target)
    }
}

#[derive(Default)]
pub(super) struct StudioState {
    pub(super) page: StudioPage,
    pub(super) view: StudioView,
    pub(super) sheet: Option<StudioSheet>,
    pub(super) extract_all: bool,
    pub(super) compact: bool,
    pub(super) inspector_visible: bool,
    pub(super) search_expanded: bool,
    pub(super) grid_keyboard_focus: bool,
    pub(super) toolbar_keyboard_focus: bool,
    pub(super) recent_sort_name: bool,
    pub(super) forward: Vec<FolderId>,
    pub(super) column: Option<BrowserPage>,
    pub(super) column_focus: Option<(SessionId, FolderId)>,
    pub(super) column_control: Option<OperationControl>,
    pub(super) column_generation: u64,
    pub(super) column_intent: Option<ColumnIntent>,
    pub(super) nav_serial: u64,
    pub(super) selection_serial: u64,
    pub(super) sheet_serial: u64,
    pub(super) last_sheet: Option<StudioSheet>,
    pub(super) last_page: Option<StudioPage>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StudioLayout {
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) sidebar: f32,
    pub(super) content: f32,
    pub(super) chrome: f32,
    pub(super) footer: f32,
    pub(super) compact: bool,
}

// The supplied 2048×1325 image is downsampled from a 1920×1243
// logical-point display. The observed Finder body maps to 920×436 points,
// not backing pixels. AppKit uses native full-size content and title controls;
// Windows retains its separate native nonclient chrome.
pub(super) const DEFAULT_WINDOW_WIDTH: f32 = if cfg!(target_os = "macos") {
    1000.
} else {
    920.
};
pub(super) const DEFAULT_WINDOW_HEIGHT: f32 = if cfg!(target_os = "macos") {
    560.
} else {
    436.
};
pub(super) const MIN_WINDOW_WIDTH: f32 = 723.;
pub(super) const MIN_WINDOW_HEIGHT: f32 = 400.;
pub(super) const GRID_PITCH: f32 = if cfg!(target_os = "macos") {
    112.
} else {
    125.
};
pub(super) const GRID_ROW_PITCH: f32 = if cfg!(target_os = "macos") {
    112.
} else {
    130.
};
pub(super) const GRID_ICON: f32 = if cfg!(target_os = "macos") { 64. } else { 55. };
// GPUI AppKit top-left offset, not center or backing pixels.
pub(super) const TRAFFIC_LIGHT_ORIGIN: f32 = 19.;
const GRID_GAP: f32 = 6.;
const ARCHIVE_PADDING: f32 = 12.;

/// Grid arrows track the actual visible number of columns. Home/End and
/// page changes continue through the same existing browser navigation.
pub(super) fn grid_navigation(
    key: &str,
    cursor: usize,
    rows: usize,
    columns: usize,
) -> Option<BrowserNavigation> {
    if rows == 0 {
        return None;
    }
    let cursor = cursor.min(rows - 1);
    let columns = columns.max(1);
    let next = match key {
        "left" => cursor.saturating_sub(1),
        "right" => cursor.saturating_add(1).min(rows - 1),
        "up" => cursor.saturating_sub(columns),
        "down" => cursor.saturating_add(columns).min(rows - 1),
        _ => return browser_navigation(key, cursor, rows),
    };
    Some(BrowserNavigation::Move(next))
}

fn grid_content_height(count: usize, columns: usize, top: f32) -> f32 {
    let rows = count.div_ceil(columns.max(1));
    if rows == 0 {
        top + 8.
    } else {
        top + rows as f32 * GRID_ROW_PITCH - GRID_GAP + 8.
    }
}

pub(super) fn window_geometry(display_width: f32, display_height: f32) -> (f32, f32, f32, f32) {
    // Leave normal room around the window; no screen capture or settings change.
    // Very small displays may constrain the otherwise usable minimum.
    let usable_width = (display_width - 48.).max(1.);
    let usable_height = (display_height - 48.).max(1.);
    (
        DEFAULT_WINDOW_WIDTH.min(usable_width),
        DEFAULT_WINDOW_HEIGHT.min(usable_height),
        MIN_WINDOW_WIDTH.min(usable_width),
        MIN_WINDOW_HEIGHT.min(usable_height),
    )
}
impl StudioLayout {
    pub(super) fn new(width: f32, height: f32) -> Self {
        let sidebar = if cfg!(target_os = "macos") {
            150f32.min((width * 0.45).max(1.))
        } else {
            (width * 0.16304)
                .round()
                .clamp(132., 190.)
                .min((width * 0.45).max(1.))
        };
        Self {
            width,
            height,
            sidebar,
            content: (width - sidebar).max(1.),
            chrome: 52.,
            footer: 26.,
            compact: width <= 980. || height <= 520.,
        }
    }

    pub(super) fn can_show_search(self) -> bool {
        self.content >= 510.
    }
    pub(super) fn compact_modes(self, searching: bool) -> bool {
        cfg!(target_os = "macos") && (searching || self.content < 675.)
    }
    pub(super) fn search_width(self) -> f32 {
        if cfg!(target_os = "macos") {
            (self.content * 0.32).clamp(130., 246.)
        } else {
            (self.content * 0.20).clamp(94., 164.)
        }
    }
    pub(super) fn can_show_inspector(self) -> bool {
        self.content >= 500.
    }

    pub(super) fn archive_split(self, view: StudioView, inspector_visible: bool) -> (f32, f32) {
        // Finder's ordinary icon/list view uses the whole content region.
        // The optional real inspector and directory column remain available.
        let right = if view == StudioView::Columns && self.can_show_inspector() {
            (self.content * 0.46).clamp(230., 420.)
        } else if inspector_visible && self.can_show_inspector() {
            (self.content * 0.37).clamp(230., 335.)
        } else {
            0.
        };
        (self.content - right, right)
    }

    pub(super) fn grid_geometry(self, inspector_visible: bool) -> (usize, f32) {
        let (left, _) = self.archive_split(StudioView::Grid, inspector_visible);
        let available = (left - ARCHIVE_PADDING * 2.).max(1.);
        let columns = ((available + GRID_GAP) / GRID_PITCH).floor().max(1.) as usize;
        let tile_width = if cfg!(target_os = "macos") {
            (GRID_PITCH - GRID_GAP).min(available).max(1.)
        } else {
            ((available - (columns - 1) as f32 * GRID_GAP) / columns as f32)
                .floor()
                .max(1.)
        };
        (columns, tile_width)
    }
}

/// Real, licensed Bootstrap Icons are supplied by the app AssetSource.
/// Never source image assets from the mockup screenshot/wallpaper.
pub(super) fn studio_fade(
    element: AnyElement,
    id: &'static str,
    generation: u64,
    duration: Duration,
    minimum: f32,
) -> AnyElement {
    use gpui::AnimationExt;
    if generation == 0 || duration.is_zero() {
        return element;
    }
    div()
        .size_full()
        .child(element)
        .with_animation(
            gpui::ElementId::NamedInteger(id.into(), generation),
            gpui::Animation::new(duration).with_easing(gpui::ease_in_out),
            move |element, delta| element.opacity(minimum + (1. - minimum) * delta),
        )
        .into_any_element()
}

pub(super) fn studio_icon(name: &'static str, size: f32, ink: u32) -> AnyElement {
    #[cfg(target_os = "macos")]
    if let Some(image) = super::mac_native_chrome::symbol(name, size, ink) {
        return gpui::img(image)
            .w(px(size))
            .h(px(size))
            .object_fit(gpui::ObjectFit::Contain)
            .into_any_element();
    }
    let name = match name {
        "more" => "sliders",
        "arrange" => "grid",
        "gallery" => "layout-three-columns",
        n => n,
    };
    svg()
        .path(format!("studio/{name}.svg"))
        .w(px(size))
        .h(px(size))
        .text_color(rgb(ink))
        .into_any_element()
}
pub(super) fn studio_file_icon(
    name: &str,
    folder: bool,
    size: f32,
    fallback: &'static str,
    ink: u32,
) -> AnyElement {
    #[cfg(target_os = "macos")]
    if let Some(image) = super::mac_native_chrome::file_icon(name, folder, size) {
        return gpui::img(image)
            .w(px(size))
            .h(px(size))
            .object_fit(gpui::ObjectFit::Contain)
            .into_any_element();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (name, folder);
    studio_icon(fallback, size, ink)
}

pub(super) fn studio_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    icon: Option<&'static str>,
    primary: bool,
    enabled: bool,
    palette: StudioPalette,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let text = if primary && enabled {
        palette.row_selected_text
    } else if enabled {
        palette.text
    } else {
        palette.muted
    };
    let bg = if primary && enabled {
        palette.row_selected
    } else {
        palette.paper
    };
    let label = label.into();
    div()
        .id(id)
        .focusable()
        .tab_index(0)
        .tab_stop(enabled)
        .h(px(if cfg!(target_os = "macos") {
            if primary {
                28.
            } else {
                26.
            }
        } else if primary {
            32.
        } else {
            30.
        }))
        .px(px(if primary { 12. } else { 8. }))
        .rounded(px(if cfg!(target_os = "macos") {
            7.
        } else if primary {
            999.
        } else {
            7.
        }))
        .border_1()
        .border_color(rgb(if primary && enabled {
            palette.row_selected
        } else if cfg!(target_os = "macos") {
            palette.line
        } else {
            palette.control_border
        }))
        .bg(rgb(bg))
        .text_size(px(13.))
        .text_color(rgb(text))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .when(primary, |e| e.font_weight(FontWeight::MEDIUM))
        .focus(move |e| e.border_color(rgb(palette.focus_border)))
        .when(enabled, |e| e.cursor_pointer())
        .hover(move |e| {
            if enabled && !primary {
                e.bg(rgb(palette.accent_bg))
            } else {
                e
            }
        })
        .on_click(move |e, w, c| {
            if enabled {
                handler(e, w, c)
            }
        })
        .children(icon.map(|name| studio_icon(name, 16., text)))
        .children((!label.is_empty()).then_some(label))
}

struct StudioToolTip {
    text: SharedString,
    palette: StudioPalette,
}
impl gpui::Render for StudioToolTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(5.))
            .rounded(px(5.))
            .border_1()
            .border_color(rgb(self.palette.line))
            .bg(rgb(self.palette.paper))
            .text_color(rgb(self.palette.text))
            .text_size(px(12.))
            .max_w(px(420.))
            .child(self.text.clone())
    }
}
fn compact_sidebar_name(name: &str) -> String {
    // Fixed 150pt sidebar, 13pt system font, icon + row padding.
    // Count wide/non-ASCII scalars conservatively so a long label ends in a
    // visible ellipsis rather than an ambiguous hard cut at the pane edge.
    let units = |c: char| {
        if !c.is_ascii() || matches!(c, 'M' | 'W' | 'm' | 'w') {
            2
        } else {
            1
        }
    };
    if name.chars().map(units).sum::<usize>() <= 12 {
        return name.to_owned();
    }
    let mut result = String::new();
    let mut used = 0;
    for c in name.chars() {
        let n = units(c);
        if used + n > 10 {
            break;
        }
        result.push(c);
        used += n;
    }
    result.push('…');
    result
}
fn icon_tooltip(id: &'static str) -> &'static str {
    match id {
        "studio-back" => crate::i18n::tr(crate::i18n::Key::K290),
        "studio-forward" => crate::i18n::tr(crate::i18n::Key::K291),
        "studio-grid" => crate::i18n::tr(crate::i18n::Key::K199),
        "studio-list" => crate::i18n::tr(crate::i18n::Key::K198),
        "studio-columns" => crate::i18n::tr(crate::i18n::Key::K200),
        "studio-gallery" => crate::i18n::tr(crate::i18n::Key::K237),
        "studio-view-picker" => crate::i18n::tr(crate::i18n::Key::K292),
        "studio-verify" => crate::i18n::tr(crate::i18n::Key::K241),
        "studio-inspector" => crate::i18n::tr(crate::i18n::Key::K293),
        "studio-extract" => crate::i18n::tr(crate::i18n::Key::K242),
        "studio-search-expand" => crate::i18n::tr(crate::i18n::Key::K029),
        "studio-arrange" => crate::i18n::tr(crate::i18n::Key::K294),
        "studio-create-toolbar" => crate::i18n::tr(crate::i18n::Key::K098),
        "studio-open-toolbar" => crate::i18n::tr(crate::i18n::Key::K100),
        "studio-more" => crate::i18n::tr(crate::i18n::Key::K295),
        _ => "Quark",
    }
}

fn icon_button(
    id: &'static str,
    icon: &'static str,
    active: bool,
    enabled: bool,
    keyboard_focus: bool,
    palette: StudioPalette,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let ink = if enabled { palette.text } else { palette.low };
    div()
        .id(id)
        .focusable()
        .tab_index(0)
        .tab_stop(enabled)
        .w(px(if cfg!(target_os = "macos") { 34. } else { 32. }))
        .h(px(32.))
        .rounded(px(999.))
        .flex()
        .items_center()
        .justify_center()
        .when(active, |e| {
            e.bg(rgba(if cfg!(target_os = "macos") {
                (palette.nav_selected & 0xffffff00) | 0x00000020
            } else {
                (palette.paper << 8) | 0xff
            }))
        })
        .when(!cfg!(target_os = "macos") || keyboard_focus, |e| {
            e.focus(move |e| e.border_1().border_color(rgb(palette.focus_border)))
        })
        .when(enabled, |e| e.cursor_pointer())
        .hover(move |e| {
            if enabled {
                if cfg!(target_os = "macos") {
                    e.bg(rgba((palette.nav_selected & 0xffffff00) | 0x00000019))
                } else {
                    e.bg(rgb(palette.accent_bg))
                }
            } else {
                e
            }
        })
        .on_click(move |e, w, c| {
            if enabled {
                handler(e, w, c)
            }
        })
        .tooltip(move |_, cx| {
            cx.new(|_| StudioToolTip {
                text: icon_tooltip(id).into(),
                palette,
            })
            .into()
        })
        .child(studio_icon(
            icon,
            if cfg!(target_os = "macos") { 20. } else { 17. },
            ink,
        ))
}

fn native_toolbar_separator(p: StudioPalette) -> Div {
    div()
        .w(px(1.))
        .h(px(20.))
        .flex_shrink_0()
        .bg(rgba((p.muted << 8) | 0x60))
}

fn pill(palette: StudioPalette) -> Div {
    div()
        .h(px(36.))
        .rounded(px(999.))
        .border_1()
        .border_color(rgb(if cfg!(target_os = "macos") {
            palette.pill
        } else {
            palette.line
        }))
        .bg(rgb(palette.pill))
        .p(px(1.5))
        .flex()
        .items_center()
        .gap(px(2.))
}

fn nav_group(label: &'static str, palette: StudioPalette) -> Div {
    div()
        .pt(px(10.))
        .pb(px(3.))
        .px(px(6.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(if cfg!(target_os = "macos") {
            palette.low
        } else {
            palette.muted
        }))
        .child(label)
}

impl Desktop {
    pub(super) fn studio_go(
        &mut self,
        page: StudioPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_marquee(cx);
        if cfg!(target_os = "macos") && page == StudioPage::Create {
            if !self.dialog && !self.probe {
                self.pages.reset_context();
                self.studio.present_create();
                cx.notify();
            }
            return;
        }
        self.studio.page = page;
        if page != StudioPage::Archive && self.studio.view == StudioView::Gallery {
            self.studio.view = StudioView::Grid;
        }
        self.studio.sheet = None;
        self.pages.reset_context();
        self.studio.cancel_column();
        self.query.clear();
        self.studio.search_expanded = false;
        if page == StudioPage::Archive {
            if let Some(Location::Search(query)) = self.model.page.as_ref().map(|p| &p.location) {
                self.query.insert(query);
            }
        }
        self.appearance.refresh(window);
        self.search_scroll = px(0.);
        self.search_layout = None;
        window.focus(&self.browser_focus);
        cx.notify();
    }

    fn studio_nav_item(
        &self,
        page: StudioPage,
        name: &'static str,
        icon: &'static str,
        badge: Option<usize>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = self.appearance.palette();
        let selected = self.studio.page == page;
        let full_label = page.title();
        let compact_variant = cfg!(target_os = "macos")
            && match page {
                StudioPage::Recent => name != crate::i18n::tr(crate::i18n::Key::K297),
                StudioPage::Operations => name != crate::i18n::tr(crate::i18n::Key::K104),
                _ => false,
            };
        div()
            .id(SharedString::from(format!("studio-nav-{page:?}")))
            .focusable()
            .tab_index(0)
            .tab_stop(true)
            .w_full()
            .h(px(32.))
            .flex_shrink_0()
            .min_w_0()
            .rounded(px(7.))
            .px(px(7.))
            .flex()
            .gap(px(7.))
            .items_center()
            .text_size(px(13.))
            .text_color(rgb(p.text))
            .when(selected, |e| {
                e.bg(rgba(p.nav_selected)).font_weight(FontWeight::SEMIBOLD)
            })
            .hover(move |e| e.bg(rgba(p.nav_selected)))
            .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
            .cursor_pointer()
            .when(compact_variant, |item| {
                item.tooltip(move |_, cx| {
                    cx.new(|_| StudioToolTip {
                        text: full_label.into(),
                        palette: p,
                    })
                    .into()
                })
            })
            .on_click(cx.listener(move |view, _, window, cx| view.studio_go(page, window, cx)))
            .child(studio_icon(
                icon,
                if cfg!(target_os = "macos") { 20. } else { 18. },
                if cfg!(target_os = "macos") && p.surface < 0x808080 {
                    0x0a9bff
                } else {
                    p.accent
                },
            ))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .children(badge.map(|n| {
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child(crate::i18n::num(n as u64))
            }))
    }

    pub(super) fn studio_sidebar(
        &self,
        layout: StudioLayout,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = self.appearance.palette();
        let sessions = self.model.open_archives();
        let count = usize::from(self.model.is_busy(JobClass::Write))
            + self.model.pending_operations().len();
        let mut items = div()
            .id("studio-sidebar-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(1.))
            .px(px(10.))
            .pt(px(0.))
            .child(self.studio_nav_item(
                StudioPage::Create,
                if cfg!(target_os = "macos") {
                    crate::i18n::tr(crate::i18n::Key::K152)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K098)
                },
                "plus-circle",
                None,
                cx,
            ))
            .child(self.studio_nav_item(
                StudioPage::Open,
                if cfg!(target_os = "macos") {
                    crate::i18n::tr(crate::i18n::Key::K296)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K100)
                },
                "folder2-open",
                None,
                cx,
            ))
            .child(self.studio_nav_item(
                StudioPage::Recent,
                if cfg!(target_os = "macos") {
                    crate::i18n::compact_nav_label(crate::i18n::Key::K297)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K297)
                },
                "clock",
                None,
                cx,
            ))
            .child(nav_group(crate::i18n::tr(crate::i18n::Key::K298), p))
            .child(self.studio_nav_item(
                StudioPage::Operations,
                if cfg!(target_os = "macos") {
                    crate::i18n::compact_nav_label(crate::i18n::Key::K104)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K104)
                },
                "arrow-down-up",
                Some(count),
                cx,
            ))
            .child(self.studio_nav_item(
                StudioPage::History,
                crate::i18n::tr(crate::i18n::Key::K106),
                "clock-history",
                None,
                cx,
            ))
            .child(nav_group(
                if cfg!(target_os = "macos") {
                    crate::i18n::tr(crate::i18n::Key::K299)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K300)
                },
                p,
            ));
        for archive in sessions {
            let session = archive.session;
            let name = archive.name.clone();
            let display_name = if cfg!(target_os = "macos") {
                compact_sidebar_name(&name)
            } else {
                name.clone()
            };
            let selected =
                self.model.session() == Some(session) && self.studio.page == StudioPage::Archive;
            let available = self.model.session() == Some(session)
                || (!self.model.is_opening()
                    && !self.model.is_busy(JobClass::Write)
                    && self.model.pending_operations().is_empty());
            items = items.child(
                div()
                    .id(SharedString::from(format!("studio-session-{session}")))
                    .focusable()
                    .tab_index(0)
                    .tab_stop(available)
                    .w_full()
                    .h(px(32.))
                    .flex_shrink_0()
                    .min_w_0()
                    .rounded(px(7.))
                    .px(px(7.))
                    .flex()
                    .gap(px(7.))
                    .items_center()
                    .text_size(px(13.))
                    .text_color(rgb(p.text))
                    .when(available, |e| e.cursor_pointer())
                    .when(selected, |e| {
                        e.bg(rgba(p.nav_selected)).font_weight(FontWeight::SEMIBOLD)
                    })
                    .hover(move |e| e.bg(rgba(p.nav_selected)))
                    .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
                    .child(studio_icon(
                        if archive.format.is_some() {
                            "archive"
                        } else {
                            "file-earmark-zip"
                        },
                        if cfg!(target_os = "macos") { 20. } else { 18. },
                        if cfg!(target_os = "macos") && p.surface < 0x808080 {
                            0x0a9bff
                        } else {
                            p.accent
                        },
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(display_name))
                    .tooltip(move |_, cx| {
                        cx.new(|_| StudioToolTip {
                            text: name.clone().into(),
                            palette: p,
                        })
                        .into()
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.model.session() == Some(session) {
                            view.studio_go(StudioPage::Archive, window, cx);
                        } else if !view.model.is_busy(JobClass::Write)
                            && !view.model.is_opening()
                            && view.model.pending_operations().is_empty()
                        {
                            view.start(Request::Activate { session }, cx);
                        }
                    })),
            );
        }
        items = items
            .child(nav_group(crate::i18n::tr(crate::i18n::Key::K301), p))
            .child(self.studio_nav_item(
                StudioPage::Settings,
                crate::i18n::tr(crate::i18n::Key::K108),
                "gear",
                None,
                cx,
            ));
        div()
            .relative()
            .h_full()
            .w(px(layout.sidebar))
            .flex_shrink_0()
            .overflow_hidden()
            .when(!cfg!(target_os = "macos"), |e| {
                e.border_r_1().border_color(rgb(p.line))
            })
            .when(self.native_translucent(), |e| {
                let alpha = if self.native_sidebar() { 0x50 } else { 0xf6 };
                e.bg(rgba((p.nav_start << 8) | alpha))
            })
            .when(!self.native_translucent(), |e| e.bg(rgb(p.nav_start)))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(layout.chrome))
                            .w_full()
                            .flex_shrink_0()
                            .when(!cfg!(target_os = "macos"), |e| {
                                e.border_b_1().border_color(rgb(p.line))
                            }),
                    )
                    .child(items),
            )
    }

    fn native_sidebar(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.native_chrome.borrow().sidebar_is_native()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
    fn native_glass(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.native_chrome.borrow().glass()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
    pub(super) fn native_translucent(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            return self.native_chrome.borrow().translucent();
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
    #[cfg(target_os = "macos")]
    pub(super) fn studio_toolbar_groups(&self, layout: StudioLayout) -> Vec<&'static str> {
        let mut groups = vec!["back", "actions"];
        if matches!(
            self.studio.page,
            StudioPage::Archive | StudioPage::Open | StudioPage::Recent
        ) {
            groups.push("view");
        }
        if matches!(self.studio.page, StudioPage::Open | StudioPage::Recent) {
            groups.push("arrange");
        }
        if layout.can_show_search()
            && matches!(
                self.studio.page,
                StudioPage::Archive | StudioPage::Open | StudioPage::Recent | StudioPage::History
            )
        {
            groups.push("search");
        }
        groups
    }
    fn studio_pill(&self, key: &'static str, p: StudioPalette) -> Div {
        #[cfg(target_os = "macos")]
        if self.native_chrome.borrow().glass() {
            let state = self.native_chrome.clone();
            return div()
                .relative()
                .h(px(36.))
                .rounded(px(999.))
                .p(px(1.5))
                .flex()
                .items_center()
                .gap(px(2.))
                .child(
                    gpui::canvas(
                        move |bounds, window, _| state.borrow_mut().show(key, bounds, window),
                        move |bounds, shown, window, _| {
                            if !shown {
                                window.paint_quad(gpui::quad(
                                    bounds,
                                    px(999.),
                                    rgb(p.pill),
                                    px(0.),
                                    rgb(p.pill),
                                    gpui::BorderStyle::default(),
                                ));
                            }
                        },
                    )
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full(),
                );
        }
        let _ = key;
        pill(p)
    }
    fn studio_search(&self, layout: StudioLayout, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.appearance.palette();
        div()
            .id("search-input")
            .track_focus(&self.search_focus)
            .tab_index(0)
            .tab_stop(true)
            .h(px(if cfg!(target_os = "macos") { 32. } else { 36. }))
            .w(px(layout.search_width()))
            .flex_shrink_0()
            .rounded(px(999.))
            .px(px(9.))
            .gap(px(6.))
            .text_size(px(13.))
            .when(!cfg!(target_os = "macos"), |e| {
                e.border_1()
                    .border_color(rgb(p.control_border))
                    .bg(rgb(p.paper))
                    .shadow_sm()
            })
            .flex()
            .items_center()
            .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::search_mouse_down))
            .on_key_down(cx.listener(Self::search_keys))
            .child(studio_icon(
                "search",
                if cfg!(target_os = "macos") { 18. } else { 17. },
                p.muted,
            ))
            .child(self.search_text(cx))
    }

    fn toolbar_click_modality(&mut self, event: &ClickEvent, cx: &mut Context<Self>) {
        // Change only the cosmetic state on the actual delivered click,
        // never during pointer capture or before the matching mouse-up.
        if matches!(event, ClickEvent::Mouse(_)) && self.studio.toolbar_keyboard_focus {
            self.studio.toolbar_keyboard_focus = false;
            cx.notify();
        }
    }

    pub(super) fn studio_toolbar(
        &self,
        layout: StudioLayout,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = self.appearance.palette();
        let archive = self.studio.page == StudioPage::Archive;
        let can_work = !self.probe
            && !self.dialog
            && !self.model.is_busy(JobClass::Write)
            && !self.model.is_opening();
        let back = self
            .model
            .page
            .as_ref()
            .and_then(|page| {
                page.breadcrumbs
                    .len()
                    .checked_sub(2)
                    .and_then(|i| page.breadcrumbs.get(i))
            })
            .map(|c| c.folder);
        let forward = self.studio.forward.last().copied();
        let title = self
            .model
            .archive
            .as_ref()
            .filter(|_| archive)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| self.studio.page.title().to_owned());
        let mut bar = div()
            .h(px(layout.chrome))
            .w_full()
            .flex_shrink_0()
            .when(!cfg!(target_os = "macos"), |e| {
                e.bg(rgb(p.panel)).border_b_1().border_color(rgb(p.line))
            })
            .when(cfg!(target_os = "macos") && !self.native_glass(), |e| {
                e.bg(rgb(p.surface))
            })
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .child(
                self.studio_pill("back", p)
                    .child(icon_button(
                        "studio-back",
                        "chevron-left",
                        false,
                        archive && back.is_some() && can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(move |v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            if let Some(folder) = back {
                                if let Some(Location::Folder(current)) =
                                    v.model.page.as_ref().map(|p| &p.location)
                                {
                                    v.studio.forward.push(*current);
                                }
                                v.browse(folder, 0, cx);
                            }
                        }),
                    ))
                    .when(cfg!(target_os = "macos"), |e| {
                        e.child(native_toolbar_separator(p))
                    })
                    .child(icon_button(
                        "studio-forward",
                        "chevron-right",
                        false,
                        archive && forward.is_some() && can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(move |v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            if let Some(folder) = v.studio.forward.pop() {
                                v.browse(folder, 0, cx);
                            }
                        }),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(if cfg!(target_os = "macos") { 4. } else { 0. }))
                    .flex()
                    .gap(px(5.))
                    .items_center()
                    .children((!cfg!(target_os = "macos")).then(|| {
                        studio_icon(
                            if archive && self.model.active_format().is_none() {
                                "file-earmark-zip"
                            } else {
                                "archive"
                            },
                            16.,
                            p.muted,
                        )
                    }))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            );
        if archive || matches!(self.studio.page, StudioPage::Open | StudioPage::Recent) {
            let mut modes = self.studio_pill("view", p);
            if layout.compact_modes(self.studio.search_expanded || !self.query.text().is_empty()) {
                modes = modes
                    .child(icon_button(
                        "studio-view-picker",
                        match self.studio.view {
                            StudioView::Grid => "grid",
                            StudioView::List => "list-ul",
                            StudioView::Columns => "layout-three-columns",
                            StudioView::Gallery => "gallery",
                        },
                        false,
                        can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.studio.sheet = Some(StudioSheet::ViewModes);
                            cx.notify();
                        }),
                    ))
                    .child(studio_icon("chevron-down", 11., p.muted));
            } else {
                for (id, icon, mode) in [
                    ("studio-grid", "grid", StudioView::Grid),
                    ("studio-list", "list-ul", StudioView::List),
                    (
                        "studio-columns",
                        "layout-three-columns",
                        StudioView::Columns,
                    ),
                    ("studio-gallery", "gallery", StudioView::Gallery),
                ] {
                    if (!archive && matches!(mode, StudioView::Columns | StudioView::Gallery))
                        || (!cfg!(target_os = "macos") && mode == StudioView::Gallery)
                    {
                        continue;
                    }
                    modes = modes.child(icon_button(
                        id,
                        icon,
                        self.studio.view == mode,
                        can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(move |v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.studio_set_view(mode, cx);
                        }),
                    ));
                    if cfg!(target_os = "macos") && mode == StudioView::List && archive {
                        modes = modes.child(native_toolbar_separator(p));
                    }
                }
            }
            bar = bar.child(modes);
        }
        if archive {
            let valid = can_work && self.model.session().is_some();
            bar = bar.child(
                self.studio_pill("actions", p)
                    .child(icon_button(
                        "studio-inspector",
                        "info-circle",
                        self.studio.inspector_visible || self.studio.view == StudioView::Columns,
                        valid
                            && layout.can_show_inspector()
                            && !matches!(
                                self.studio.view,
                                StudioView::Columns | StudioView::Gallery
                            ),
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.studio.inspector_visible = !v.studio.inspector_visible;
                            cx.notify();
                        }),
                    ))
                    .when(cfg!(target_os = "macos"), |d| {
                        d.child(native_toolbar_separator(p))
                    })
                    .child(icon_button(
                        "studio-verify",
                        "check-circle",
                        false,
                        valid,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            if let Some(session) = v.model.session() {
                                v.pages.capture_verify(session);
                                v.studio.sheet = Some(StudioSheet::Verify);
                            }
                            cx.notify();
                        }),
                    ))
                    .child(icon_button(
                        "studio-extract",
                        "box-arrow-down",
                        false,
                        valid,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.pages.reset_context();
                            v.studio.extract_all = v.model.selected.is_empty();
                            v.studio.sheet = Some(StudioSheet::Extract);
                            cx.notify();
                        }),
                    ))
                    .when(cfg!(target_os = "macos"), |d| {
                        d.child(icon_button(
                            "studio-more",
                            "more",
                            false,
                            valid,
                            self.studio.toolbar_keyboard_focus,
                            p,
                            cx.listener(|v, event, _, cx| {
                                v.toolbar_click_modality(event, cx);
                                v.studio.sheet = Some(StudioSheet::Actions);
                                cx.notify();
                            }),
                        ))
                    }),
            );
        }
        if cfg!(target_os = "macos")
            && matches!(self.studio.page, StudioPage::Open | StudioPage::Recent)
        {
            bar = bar.child(
                self.studio_pill("arrange", p)
                    .child(icon_button(
                        "studio-arrange",
                        "arrange",
                        self.studio.recent_sort_name,
                        can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.studio.sheet = Some(StudioSheet::Arrange);
                            cx.notify();
                        }),
                    ))
                    .child(studio_icon("chevron-down", 11., p.muted)),
            );
        }
        if cfg!(target_os = "macos") && !archive {
            bar = bar.child(
                self.studio_pill("actions", p)
                    .child(icon_button(
                        "studio-create-toolbar",
                        "plus",
                        false,
                        can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, w, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.studio_go(StudioPage::Create, w, cx)
                        }),
                    ))
                    .child(icon_button(
                        "studio-open-toolbar",
                        "folder2-open",
                        false,
                        can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.open_dialog(cx)
                        }),
                    ))
                    .child(icon_button(
                        "studio-more",
                        "more",
                        false,
                        can_work,
                        self.studio.toolbar_keyboard_focus,
                        p,
                        cx.listener(|v, event, _, cx| {
                            v.toolbar_click_modality(event, cx);
                            v.studio.sheet = Some(StudioSheet::Actions);
                            cx.notify();
                        }),
                    )),
            );
        }
        if layout.can_show_search()
            && matches!(
                self.studio.page,
                StudioPage::Archive | StudioPage::Open | StudioPage::Recent | StudioPage::History
            )
        {
            if cfg!(target_os = "macos")
                && !self.studio.search_expanded
                && self.query.text().is_empty()
            {
                bar = bar.child(self.studio_pill("search", p).child(icon_button(
                    "studio-search-expand",
                    "search",
                    false,
                    can_work,
                    self.studio.toolbar_keyboard_focus,
                    p,
                    cx.listener(|v, event, w, cx| {
                        v.toolbar_click_modality(event, cx);
                        v.studio.search_expanded = true;
                        w.focus(&v.search_focus);
                        cx.notify();
                    }),
                )));
            } else if cfg!(target_os = "macos") {
                bar = bar.child(
                    self.studio_pill("search", p)
                        .child(self.studio_search(layout, cx)),
                );
            } else {
                bar = bar.child(self.studio_search(layout, cx));
            }
        }
        // No manual theme toggle: appearance follows the operating system.
        bar
    }

    pub(super) fn studio_set_view(&mut self, mode: StudioView, cx: &mut Context<Self>) {
        self.cancel_marquee(cx);
        if self.studio.view == mode {
            return;
        }
        self.studio.cancel_column();
        self.studio.view = mode;
        self.row_scroll = UniformListScrollHandle::new();
        self.grid_scroll = ScrollHandle::new();
        self.grid_layout = ScrollHandle::new();
        self.grid_scroll_pending.set(None);
        if self.studio.page == StudioPage::Archive {
            if mode == StudioView::Grid {
                self.request_grid_focus_scroll(self.cursor);
            } else if mode == StudioView::Gallery || cfg!(target_os = "macos") {
                self.grid_scroll.scroll_to_item(self.cursor);
            } else {
                self.row_scroll
                    .scroll_to_item(self.cursor, ScrollStrategy::Top);
            }
            if mode == StudioView::Columns && !self.model.is_busy(JobClass::Browse) {
                if let Some(RowTarget::Folder(folder)) = self
                    .model
                    .page
                    .as_ref()
                    .and_then(|page| page.rows.get(self.cursor))
                    .map(|row| row.target)
                    .filter(|target| self.model.selected.contains(target))
                {
                    self.studio_column(folder, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn studio_select(
        &mut self,
        index: usize,
        extend: bool,
        double: bool,
        cx: &mut Context<Self>,
    ) {
        if self.dialog || self.model.is_busy(JobClass::Browse) {
            return;
        }
        let Some(row) = self
            .model
            .page
            .as_ref()
            .and_then(|p| p.rows.get(index))
            .cloned()
        else {
            return;
        };
        if extend {
            self.toggle_row(index, cx);
            return;
        }
        if self.cursor != index || !self.model.selected.contains(&row.target) {
            self.studio.selection_serial = self.studio.selection_serial.wrapping_add(1);
        }
        self.cursor = index;
        self.model.select_target(row.target, false);
        match row.target {
            RowTarget::Folder(folder) => {
                self.model.cancel(JobClass::Preview);
                self.model.preview_entry = None;
                self.model.preview = None;
                self.model.additional_preview_integrity = None;
                self.model.image_preview = None;
                self.render_image = None;
                self.preview_lines.clear();
                self.studio.cancel_column();
                if double {
                    self.studio.forward.clear();
                    self.browse(folder, 0, cx);
                } else if self.studio.view == StudioView::Columns {
                    self.studio_column(folder, cx);
                }
            }
            RowTarget::Entry(_) if row.supported => {
                self.studio.cancel_column();
                self.activate_row(index, false, cx);
                if double
                    && self
                        .model
                        .active_format()
                        .is_none_or(|format| format.capabilities.text_or_hex_preview)
                {
                    self.pages.reset_context();
                    self.studio.sheet = Some(StudioSheet::Preview);
                }
            }
            _ => {
                self.studio.cancel_column();
            }
        }
        cx.notify();
    }

    fn studio_choose_column_child(
        &mut self,
        session: SessionId,
        folder: FolderId,
        target: RowTarget,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if self.probe
            || self.dialog
            || self.studio.sheet.is_some()
            || self.studio.page != StudioPage::Archive
            || self.studio.view != StudioView::Columns
            || self.model.is_busy(JobClass::Browse)
            || self.model.session() != Some(session)
            || self.studio.column_generation != generation
            || self.studio.column_focus != Some((session, folder))
            || !self.studio.column.as_ref().is_some_and(|page| {
                page.session == session
                    && page.location == Location::Folder(folder)
                    && page.rows.iter().any(|row| row.target == target)
            })
        {
            return;
        }
        let request = Request::Browse {
            session,
            folder,
            offset: 0,
            limit: PAGE_LIMIT,
        };
        match self.model.start(request) {
            Ok(job) => {
                let id = job.id;
                self.query.clear();
                self.studio.forward.clear();
                self.dispatch_job(job, cx);
                self.studio.column_intent = Some(ColumnIntent {
                    job: id,
                    generation: self.studio.column_generation,
                    session,
                    folder,
                    target,
                });
            }
            Err(error) => self.error(error, cx),
        }
    }

    fn studio_column(&mut self, folder: FolderId, cx: &mut Context<Self>) {
        let Some(session) = self.model.session() else {
            return;
        };
        self.studio.cancel_column();
        let control = OperationControl::default();
        self.studio.column_control = Some(control.clone());
        self.studio.column_focus = Some((session, folder));
        let generation = self.studio.column_generation;
        let backend = self.backend.clone();
        let work = cx.background_executor().spawn(async move {
            backend.execute(
                Request::Browse {
                    session,
                    folder,
                    offset: 0,
                    limit: PAGE_LIMIT,
                },
                &control,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |v, cx| {
                if v.studio.column_generation != generation
                    || v.model.session() != Some(session)
                    || v.studio.column_focus != Some((session, folder))
                {
                    return;
                }
                v.studio.column_control = None;
                match result {
                    Ok(response) if v.model.accepts_column_page(session, folder, &response) => {
                        match response {
                            Response::Page(page) | Response::AdditionalPage { page, .. } => {
                                v.studio.column = Some(page)
                            }
                            _ => {}
                        }
                    }
                    Err(e) if e.kind != ErrorKind::Cancelled => v.error(e, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn studio_row(
        &self,
        index: usize,
        grid: bool,
        tile_width: f32,
        focused: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = self.appearance.palette();
        let page = self.model.page.as_ref().expect("bounded page");
        let row = &page.rows[index];
        let rendered_session = page.session;
        let rendered_location = page.location.clone();
        let rendered_offset = page.offset;
        let rendered_target = row.target;
        let folder = matches!(row.target, RowTarget::Folder(_));
        let native_grid = grid && cfg!(target_os = "macos");
        let native_list = !grid && cfg!(target_os = "macos");
        let native_column = native_list && self.studio.view == StudioView::Columns;
        let selected = self.model.selected.contains(&row.target)
            || (self.cursor == index
                && self.model.preview_entry.is_some()
                && self.model.preview_entry
                    == match row.target {
                        RowTarget::Entry(id) => Some(id),
                        _ => None,
                    });
        let ink = if selected {
            p.row_selected_text
        } else {
            p.text
        };
        let icon = if folder {
            "folder-fill"
        } else {
            "file-earmark"
        };
        let icon_ink = if selected {
            p.row_selected_text
        } else {
            p.accent
        };
        let element = div()
            .id(SharedString::from(format!("studio-row-{index}")))
            .h(px(if grid {
                GRID_ROW_PITCH - GRID_GAP
            } else if native_column {
                22.
            } else if native_list {
                20.
            } else if self.studio.compact {
                28.
            } else {
                32.
            }))
            .w(if grid { px(tile_width) } else { px(0.) })
            .when(grid || cfg!(target_os = "macos"), |e| e.flex_shrink_0())
            .when(!grid, |e| e.w_full())
            .flex()
            .items_center()
            .gap(px(if native_grid {
                2.
            } else if native_list {
                5.
            } else if grid {
                8.
            } else {
                9.
            }))
            .px(px(if grid { 4. } else { 9. }))
            .rounded(px(if native_list {
                9.
            } else if selected || grid {
                6.
            } else {
                0.
            }))
            .text_size(px(13.))
            .text_color(rgb(ink))
            .bg(rgb(if selected && !native_grid {
                p.row_selected
            } else if native_list && !native_column && index % 2 == 1 {
                p.panel
            } else {
                p.surface
            }))
            .when(!selected && !grid && !native_list, |e| {
                e.border_b_1().border_color(rgb(p.line))
            })
            .when(!native_grid && focused && self.cursor == index, |e| {
                e.border_1()
                    .border_color(rgb(row_cursor_border(true, true, p)))
            })
            .hover(move |e| {
                if selected || native_grid {
                    e
                } else {
                    e.bg(rgb(p.accent_bg))
                }
            })
            .cursor_pointer()
            .on_click(cx.listener(move |v, event: &ClickEvent, window, cx| {
                if event.standard_click()
                    && v.studio.sheet.is_none()
                    && v.model.page.as_ref().is_some_and(|page| {
                        page.session == rendered_session
                            && page.location == rendered_location
                            && page.offset == rendered_offset
                            && page
                                .rows
                                .get(index)
                                .is_some_and(|row| row.target == rendered_target)
                    })
                {
                    window.focus(&v.browser_focus);
                    v.studio.grid_keyboard_focus = false;
                    let m = event.modifiers();
                    v.studio_select(
                        index,
                        m.control || m.platform || m.shift,
                        event.click_count() > 1,
                        cx,
                    );
                }
            }));
        let label = div()
            .min_w_0()
            .when(grid && !native_grid, |e| {
                e.w_full().text_center().line_height(px(15.)).line_clamp(2)
            })
            .when(native_grid, |e| {
                e.max_w(px((tile_width - 8.).max(24.)))
                    .px(px(4.))
                    .rounded(px(4.))
                    .text_center()
                    .line_height(px(15.))
                    .line_clamp(2)
                    .when(selected, |e| e.bg(rgb(p.row_selected)))
            })
            .when(!grid, |e| e.truncate())
            .child(row.name.clone());
        let thumbnail = match row.target {
            RowTarget::Entry(entry) if self.model.preview_entry == Some(entry) => {
                self.native_preview_image()
            }
            _ => None,
        };
        let glyph = if let Some(image) = thumbnail {
            gpui::img(image)
                .w(px(if grid {
                    GRID_ICON
                } else if native_list {
                    16.
                } else {
                    22.
                }))
                .h(px(if grid {
                    GRID_ICON
                } else if native_list {
                    16.
                } else {
                    22.
                }))
                .rounded(px(4.))
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element()
        } else if cfg!(target_os = "macos") {
            studio_file_icon(
                &row.name,
                folder,
                if grid {
                    GRID_ICON
                } else if native_list {
                    16.
                } else {
                    22.
                },
                icon,
                icon_ink,
            )
        } else if grid && !folder {
            div()
                .w(px(GRID_ICON))
                .h(px(GRID_ICON))
                .rounded(px(5.))
                .bg(rgb(p.paper))
                .border_1()
                .border_color(rgb(p.line))
                .flex()
                .items_center()
                .justify_center()
                .child(studio_icon(icon, 36., p.muted))
                .into_any_element()
        } else {
            studio_icon(icon, if grid { GRID_ICON } else { 19. }, icon_ink).into_any_element()
        };

        if grid {
            let glyph = if native_grid {
                div()
                    .w(px(GRID_ICON + 8.))
                    .h(px(GRID_ICON + 8.))
                    .flex_shrink_0()
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |e| {
                        e.bg(rgba((p.nav_selected & 0xffffff00) | 0x20))
                    })
                    .when(
                        focused && self.studio.grid_keyboard_focus && self.cursor == index,
                        |e| {
                            e.border_1()
                                .border_color(rgb(row_cursor_border(true, true, p)))
                        },
                    )
                    .child(glyph)
                    .into_any_element()
            } else {
                glyph
            };
            element
                .flex_col()
                .items_center()
                .justify_start()
                .pt(px(1.))
                .child(glyph)
                .child(label)
        } else {
            element
                .children((folder && !native_column).then(|| {
                    studio_icon("chevron-right", if native_list { 10. } else { 15. }, ink)
                }))
                .child(glyph)
                .child(label.flex_1())
                .children((native_column && folder).then(|| studio_icon("chevron-right", 11., ink)))
                .when(!native_column, |e| {
                    e.when(native_list, |e| {
                        e.child(
                            div()
                                .w(px(90.))
                                .text_right()
                                .text_size(px(12.))
                                .text_color(rgb(if selected { ink } else { p.muted }))
                                .child(row.size.map(format_size_ru).unwrap_or_else(|| "—".into())),
                        )
                    })
                    .child(
                        div()
                            .w(px(if native_list { 90. } else { 68. }))
                            .text_right()
                            .text_size(px(12.))
                            .child(
                                row.compressed_size
                                    .map(format_size_ru)
                                    .unwrap_or_else(|| "—".into()),
                            ),
                    )
                })
        }
    }

    fn studio_files(
        &self,
        layout: StudioLayout,
        focused: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = self.appearance.palette();
        let (left, _) = layout.archive_split(self.studio.view, self.studio.inspector_visible);
        let (columns, tile_width) = layout.grid_geometry(self.studio.inspector_visible);
        let count = self.model.page.as_ref().map_or(0, |page| page.rows.len());
        let grid = self.studio.view == StudioView::Grid;
        let mut list = div()
            .w(px(left))
            .min_w_0()
            .min_h_0()
            // A concrete viewport prevents Taffy from growing this browser
            // to the full grid content height before the window clips it.
            .h(px((layout.height - layout.chrome - layout.footer).max(1.)))
            .flex_shrink_0()
            .px(px(ARCHIVE_PADDING))
            .flex()
            .flex_col();
        if !(grid || cfg!(target_os = "macos") && self.studio.view == StudioView::Columns) {
            list = list.child(
                div()
                    .h(px(27.))
                    .px(px(9.))
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.))
                    .text_color(rgb(p.muted))
                    .child(
                        div()
                            .flex_1()
                            .child(crate::i18n::tr(crate::i18n::Key::K121)),
                    )
                    .when(cfg!(target_os = "macos"), |e| {
                        e.child(
                            div()
                                .w(px(90.))
                                .text_right()
                                .child(crate::i18n::tr(crate::i18n::Key::K122)),
                        )
                    })
                    .child(
                        div()
                            .w(px(90.))
                            .text_right()
                            .child(crate::i18n::tr(crate::i18n::Key::K302)),
                    ),
            );
        }
        if count == 0 {
            list = list.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .child(studio_icon("archive", 48., p.muted))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if self.model.is_busy(JobClass::Browse) {
                                crate::i18n::tr(crate::i18n::Key::K303)
                            } else {
                                crate::i18n::tr(crate::i18n::Key::K304)
                            }),
                    ),
            );
        } else if grid {
            // Scroll a bounded content box with an explicit intrinsic row
            // extent. A wrapping flex viewport alone can clip its overflow
            // without publishing its full scroll height on GPUI/macOS.
            let top = if cfg!(target_os = "macos") { 10. } else { 27. };
            let height = grid_content_height(count, columns, top);
            let content = div()
                .id("studio-grid-content")
                .w_full()
                .h(px(height))
                .flex_shrink_0()
                .pt(px(top))
                .flex()
                .flex_wrap()
                .content_start()
                .gap(px(GRID_GAP))
                .track_scroll(&self.grid_layout)
                .children(
                    (0..count).map(|index| self.studio_row(index, true, tile_width, focused, cx)),
                );
            let scroll = div()
                .id("studio-grid-scroll")
                .w_full()
                .flex_1()
                .min_h_0()
                // We route actual native wheel events from the window capture
                // callback. GPUI default hitbox scroll was not delivered in the
                // live native shell; hidden still clips to the actual viewport
                // and uses the tracked signed scroll offset, without a duplicate
                // framework handler.
                .overflow_hidden()
                .track_scroll(&self.grid_scroll)
                .child(content);
            list = list.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(scroll)
                    .child(self.marquee_overlay(p, cx)),
            );
        } else if cfg!(target_os = "macos") {
            // GPUI's uniform-list viewport returned no visible rows in the
            // live macOS native shell. A browser page is already bounded to
            // PAGE_LIMIT (256), just like its grid; use the actual same rows in
            // a normal scrolling column and preserve keyboard scroll-to-item.
            list = list.child(
                div()
                    .id("studio-archive-rows")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .track_scroll(&self.grid_scroll)
                    .children(
                        (0..count).map(|index| self.studio_row(index, false, 0., focused, cx)),
                    ),
            );
        } else {
            list = list.child(
                uniform_list(
                    "studio-archive-list",
                    count,
                    cx.processor(move |view, range: Range<usize>, window, cx| {
                        let focused = view.browser_focus.is_focused(window);
                        range
                            .map(|index| view.studio_row(index, false, 0., focused, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(self.row_scroll.clone())
                .flex_1()
                .h_full(),
            );
        }
        if let Some(page) = &self.model.page {
            if page.total > PAGE_LIMIT {
                let prev = page.previous_offset().is_some();
                let next = page.next_offset().is_some();
                list = list.child(
                    div()
                        .h(px(if cfg!(target_os = "macos") { 22. } else { 32. }))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .justify_between()
                        .child(div().text_size(px(12.)).text_color(rgb(p.muted)).child(
                            crate::ui_fmt!(
                                K305,
                                crate::i18n::num((page.offset + 1) as u64),
                                crate::i18n::num((page.offset + page.rows.len()) as u64),
                                crate::i18n::num(page.total as u64)
                            ),
                        ))
                        .child(studio_button(
                            "studio-prev-page",
                            crate::i18n::tr(crate::i18n::Key::K290),
                            None,
                            false,
                            prev,
                            p,
                            cx.listener(|v, _, _, cx| v.advance(false, cx)),
                        ))
                        .child(studio_button(
                            "studio-next-page",
                            crate::i18n::tr(crate::i18n::Key::K306),
                            None,
                            false,
                            next,
                            p,
                            cx.listener(|v, _, _, cx| v.advance(true, cx)),
                        )),
                );
            }
        }
        list
    }

    fn studio_inspector(&self, layout: StudioLayout, cx: &Context<Self>) -> impl IntoElement {
        let p = self.appearance.palette();
        let (_, right) = layout.archive_split(self.studio.view, self.studio.inspector_visible);
        let row = self
            .model
            .page
            .as_ref()
            .and_then(|page| page.rows.get(self.cursor));
        let mut panel = div()
            .id("studio-inspector")
            .h_full()
            .w(px(right))
            .min_w_0()
            .min_h_0()
            .flex_shrink_0()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(rgb(p.line))
            .p(px(13.))
            .flex()
            .flex_col();
        if self.studio.view == StudioView::Columns {
            if let Some(page) = &self.studio.column {
                for item in &page.rows {
                    let session = page.session;
                    let Location::Folder(folder) = &page.location else {
                        continue;
                    };
                    let folder = *folder;
                    let generation = self.studio.column_generation;
                    let target = item.target;
                    let label = item.name.clone();
                    let icon = if matches!(target, RowTarget::Folder(_)) {
                        "folder-fill"
                    } else {
                        "file-earmark"
                    };
                    panel = panel.child(
                        div()
                            .id(SharedString::from(format!("studio-column-{target:?}")))
                            .focusable()
                            .tab_index(0)
                            .tab_stop(true)
                            .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
                            .h(px(if cfg!(target_os = "macos") { 22. } else { 32. }))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(if cfg!(target_os = "macos") { 6. } else { 12. }))
                            .when(!cfg!(target_os = "macos"), |d| {
                                d.border_b_1().border_color(rgb(p.line))
                            })
                            .cursor_pointer()
                            .child(studio_icon(icon, 19., p.accent))
                            .child(div().min_w_0().truncate().child(label))
                            .on_click(cx.listener(move |v, event: &ClickEvent, window, cx| {
                                if event.standard_click() {
                                    v.studio_choose_column_child(
                                        session, folder, target, generation, cx,
                                    );
                                    window.focus(&v.browser_focus);
                                }
                            })),
                    );
                }
                return panel;
            }
        }
        let Some(row) = row else {
            return panel.child(
                div()
                    .text_color(rgb(p.muted))
                    .child(crate::i18n::tr(crate::i18n::Key::K307)),
            );
        };
        let folder = matches!(row.target, RowTarget::Folder(_));
        let preview_height = (right * 0.60).clamp(95., 200.);
        let visual = if let Some(image) = self.native_preview_image().filter(|_| {
            self.model
                .preview_entry
                .is_some_and(|id| row.target == RowTarget::Entry(id))
        }) {
            gpui::img(image)
                .w_full()
                .h(px(preview_height))
                .rounded(px(11.))
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element()
        } else {
            div()
                .h(px(preview_height))
                .w_full()
                .rounded(px(11.))
                .bg(rgb(p.paper))
                .flex()
                .items_center()
                .justify_center()
                .child(studio_icon(
                    if folder {
                        "folder-fill"
                    } else {
                        "file-earmark"
                    },
                    72.,
                    p.accent,
                ))
                .into_any_element()
        };
        panel = panel
            .child(visual)
            .child(
                div()
                    .mt(px(18.))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.name.clone()),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(p.muted))
                    .child(if folder {
                        crate::i18n::tr(crate::i18n::Key::K124).to_owned()
                    } else {
                        row.name
                            .rsplit_once('.')
                            .map(|(_, s)| s.to_uppercase())
                            .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K125).into())
                    }),
            );
        let savings = match (row.size, row.compressed_size) {
            (Some(a), Some(b)) if a > 0 && a >= b => format!(
                "{} · {} %",
                format_size_ru(a - b),
                ((a - b) as f64 / a as f64 * 100.).round() as u64
            ),
            _ => "—".into(),
        };
        let integrity = if let Some(integrity) =
            self.model.additional_preview_integrity.filter(|_| {
                self.model
                    .preview
                    .as_ref()
                    .is_some_and(|preview| row.target == RowTarget::Entry(preview.entry))
            }) {
            crate::format_contract::preview_status_ru(integrity)
        } else if self
            .model
            .active_format()
            .is_some_and(|format| !format.capabilities.multi_member_selection)
        {
            crate::i18n::tr(crate::i18n::Key::K308)
        } else if self.model.active_format().is_some() {
            crate::i18n::tr(crate::i18n::Key::K309)
        } else if self.native_preview_image().is_some()
            && self
                .model
                .preview_entry
                .is_some_and(|id| row.target == RowTarget::Entry(id))
            || self.model.preview.as_ref().is_some_and(|preview| {
                preview.crc_verified && row.target == RowTarget::Entry(preview.entry)
            })
        {
            crate::i18n::tr(crate::i18n::Key::K310)
        } else {
            crate::i18n::tr(crate::i18n::Key::K311)
        };
        panel = panel.child(
            div()
                .mt(px(10.))
                .pt(px(9.))
                .border_t_1()
                .border_color(rgb(p.line))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(detail(
                    crate::i18n::tr(crate::i18n::Key::K312),
                    row.size.map(format_size_ru).unwrap_or_else(|| "—".into()),
                    p.text,
                    p,
                ))
                .child(detail(
                    crate::i18n::tr(crate::i18n::Key::K302),
                    row.compressed_size
                        .map(format_size_ru)
                        .unwrap_or_else(|| "—".into()),
                    p.text,
                    p,
                ))
                .child(detail(
                    crate::i18n::tr(crate::i18n::Key::K313),
                    savings,
                    p.success,
                    p,
                ))
                .children(self.model.active_format().map(|format| {
                    detail(
                        crate::i18n::tr(crate::i18n::Key::K144),
                        crate::format_contract::archive_label(format.kind).into(),
                        p.text,
                        p,
                    )
                }))
                .child(detail(
                    crate::i18n::tr(crate::i18n::Key::K314),
                    row.method.clone().unwrap_or_else(|| "—".into()),
                    p.text,
                    p,
                ))
                .child(detail(
                    crate::i18n::tr(crate::i18n::Key::K315),
                    integrity.into(),
                    p.text,
                    p,
                )),
        );
        if !folder
            && row.supported
            && self
                .model
                .active_format()
                .is_none_or(|format| format.capabilities.text_or_hex_preview)
        {
            panel = panel.child(div().mt(px(12.)).flex().justify_end().child(studio_button(
                "studio-quick-preview",
                crate::i18n::tr(crate::i18n::Key::K265),
                Some("eye"),
                false,
                true,
                p,
                cx.listener(|v, _, _, cx| {
                    v.activate_row(v.cursor, false, cx);
                    v.pages.reset_context();
                    v.studio.sheet = Some(StudioSheet::Preview);
                    cx.notify();
                }),
            )));
        }
        panel
    }

    fn studio_gallery(
        &self,
        layout: StudioLayout,
        focused: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = self.appearance.palette();
        let Some(page) = self.model.page.as_ref() else {
            return div().flex_1().into_any_element();
        };
        let rows = &page.rows;
        let row = rows.get(self.cursor);
        let mut main = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.));
        if let Some(row) = row {
            let entry = match row.target {
                RowTarget::Entry(id) => Some(id),
                RowTarget::Folder(_) => None,
            };
            let valid_preview = entry.is_some() && self.model.preview_entry == entry;
            let image = if valid_preview {
                self.native_preview_image()
            } else {
                None
            };
            if let Some(image) = image {
                main = main.child(
                    gpui::img(image)
                        .w(px((layout.content - 70.).min(440.)))
                        .h(px((layout.height - 215.).max(72.)))
                        .object_fit(gpui::ObjectFit::Contain),
                );
            } else if valid_preview
                && self.model.preview.is_some()
                && !self.preview_lines.is_empty()
            {
                let mut text = div()
                    .w(px((layout.content - 60.).min(480.)))
                    .max_h(px((layout.height - 225.).max(60.)))
                    .overflow_hidden()
                    .rounded(px(7.))
                    .bg(rgb(p.paper))
                    .p(px(12.))
                    .text_size(px(12.));
                for line in self.preview_lines.iter().take(12) {
                    text = text.child(div().truncate().child(line.clone()));
                }
                main = main.child(text).child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(crate::i18n::tr(crate::i18n::Key::K316)),
                );
            } else {
                let folder = matches!(row.target, RowTarget::Folder(_));
                main = main.child(studio_file_icon(
                    &row.name,
                    folder,
                    64.,
                    if folder {
                        "folder-fill"
                    } else {
                        "file-earmark"
                    },
                    p.accent,
                ));
                main = main.child(div().text_size(px(11.)).text_color(rgb(p.muted)).child(
                    if !row.supported {
                        crate::i18n::tr(crate::i18n::Key::K317)
                    } else if folder {
                        crate::i18n::tr(crate::i18n::Key::K318)
                    } else {
                        crate::i18n::tr(crate::i18n::Key::K319)
                    },
                ));
            }
            main = main.child(
                div()
                    .max_w(px((layout.content - 32.).max(80.)))
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(row.name.clone()),
            );
        } else {
            main = main.child(
                div()
                    .text_color(rgb(p.muted))
                    .child(crate::i18n::tr(crate::i18n::Key::K304)),
            );
        }
        let mut root = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(main);
        if !rows.is_empty() {
            root = root.child(
                div()
                    .id("studio-gallery-strip")
                    .w_full()
                    .h(px(112.))
                    .flex_shrink_0()
                    .overflow_x_scroll()
                    .flex()
                    .gap(px(GRID_GAP))
                    .px(px(10.))
                    .track_scroll(&self.grid_scroll)
                    .children(
                        (0..rows.len())
                            .map(|i| self.studio_row(i, true, GRID_PITCH - GRID_GAP, focused, cx)),
                    ),
            );
        }
        if page.total > PAGE_LIMIT {
            root = root.child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(10.))
                    .child(studio_button(
                        "gallery-prev",
                        crate::i18n::tr(crate::i18n::Key::K290),
                        None,
                        false,
                        page.previous_offset().is_some(),
                        p,
                        cx.listener(|v, _, _, cx| v.advance(false, cx)),
                    ))
                    .child(studio_button(
                        "gallery-next",
                        crate::i18n::tr(crate::i18n::Key::K306),
                        None,
                        false,
                        page.next_offset().is_some(),
                        p,
                        cx.listener(|v, _, _, cx| v.advance(true, cx)),
                    )),
            );
        }
        root.into_any_element()
    }

    pub(super) fn studio_content(
        &mut self,
        layout: StudioLayout,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.studio.page != StudioPage::Archive {
            return self.studio_non_archive(layout, cx);
        }
        if self.studio.view == StudioView::Gallery {
            return self.studio_gallery(layout, focused, cx);
        }
        let (_, right) = layout.archive_split(self.studio.view, self.studio.inspector_visible);
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(self.studio_files(layout, focused, cx))
            .children((right > 0.).then(|| {
                div()
                    .w(px(right))
                    .h_full()
                    .flex_shrink_0()
                    .child(studio_fade(
                        self.studio_inspector(layout, cx).into_any_element(),
                        "studio-inspector-transition",
                        self.studio.selection_serial,
                        self.appearance
                            .preferences()
                            .motion
                            .duration(crate::system_appearance::MotionRole::Selection),
                        0.97,
                    ))
            }))
            .into_any_element()
    }

    pub(super) fn studio_footer(
        &mut self,
        layout: StudioLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.appearance.palette();
        let archive = self.studio.page == StudioPage::Archive;
        let mut label = if archive {
            self.model
                .archive
                .as_ref()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Quark".into())
        } else {
            "Quark".into()
        };
        if archive {
            if let Some(page) = &self.model.page {
                for c in page.breadcrumbs.iter().skip(1) {
                    label.push_str("  ›  ");
                    label.push_str(&c.label);
                }
            }
        } else {
            label.push_str("  ›  ");
            label.push_str(self.studio.page.title());
        }
        let status = if self.close_blocked {
            crate::i18n::tr(crate::i18n::Key::K320).to_owned()
        } else if let Some(Notice::Error(error)) = &self.model.notice {
            error.presentation()
        } else if let Some(Notice::Cancelled) = &self.model.notice {
            crate::i18n::tr(crate::i18n::Key::K090).to_owned()
        } else if let Some(job) = self.model.job(JobClass::Write) {
            let progress = job.control.progress();
            format!(
                "{} · {}",
                crate::i18n::phase(&progress.phase),
                format_size_ru(progress.completed_bytes)
            )
        } else if archive {
            self.model
                .page
                .as_ref()
                .map(|page| crate::ui_fmt!(K321, crate::i18n::num(page.total as u64)))
                .unwrap_or_default()
        } else {
            String::new()
        };
        // The Mac toolbar and keyboard/column navigation provide the actual
        // parent/forward routes. Keep the bottom strip for real status/count
        // only; omit the redundant visible archive path and crumb controls.
        if cfg!(target_os = "macos") {
            return div()
                .h(px(layout.footer))
                .w_full()
                .flex_shrink_0()
                .bg(rgb(p.surface))
                .px(px(9.))
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(12.))
                .text_color(rgb(p.muted))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(status.lines().next().unwrap_or("").to_owned()),
                )
                .into_any_element();
        }
        div()
            .h(px(layout.footer))
            .w_full()
            .flex_shrink_0()
            .bg(rgb(if cfg!(target_os = "macos") {
                p.surface
            } else {
                p.panel
            }))
            .when(!cfg!(target_os = "macos"), |e| {
                e.border_t_1().border_color(rgb(p.line))
            })
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(7.))
            .text_size(px(12.))
            .text_color(rgb(p.muted))
            .child(studio_icon(
                if archive && self.model.active_format().is_none() {
                    "file-earmark-zip"
                } else {
                    "archive"
                },
                12.,
                p.muted,
            ))
            .child(if archive {
                self.nav(window, cx).into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(p.text))
                    .child(label)
                    .into_any_element()
            })
            .child(
                div()
                    .min_w_0()
                    .max_w(relative(0.5))
                    .truncate()
                    .text_size(px(12.))
                    .child(status),
            )
            .into_any_element()
    }
}

impl StudioState {
    fn present_create(&mut self) {
        self.sheet = Some(StudioSheet::Create);
    }
    pub(super) fn cancel_column(&mut self) {
        if let Some(control) = self.column_control.take() {
            control.cancel();
        }
        self.column_generation = self.column_generation.wrapping_add(1);
        self.column_intent = None;
        self.column_focus = None;
        self.column = None;
    }
}

pub(super) fn detail(label: &'static str, value: String, ink: u32, p: StudioPalette) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .text_size(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(rgb(p.muted))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(rgb(ink))
                .font_weight(FontWeight::MEDIUM)
                .child(value),
        )
}

pub(super) fn format_size_ru(bytes: u64) -> String {
    let units = [
        crate::i18n::Key::K322,
        crate::i18n::Key::K323,
        crate::i18n::Key::K324,
        crate::i18n::Key::K325,
        crate::i18n::Key::K326,
    ];
    if bytes < 1024 {
        return crate::i18n::template(
            crate::i18n::Key::K327,
            &[],
            &[("bytes", crate::i18n::num(bytes))],
        );
    }
    let mut n = bytes as f64;
    let mut unit = 0;
    while n >= 1024. && unit + 1 < units.len() {
        n /= 1024.;
        unit += 1;
    }
    let value = if (n - n.round()).abs() < 0.05 {
        crate::i18n::decimal(n, 0)
    } else {
        crate::i18n::decimal(n, 1)
    };
    format!("{value} {}", crate::i18n::tr(units[unit]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_sidebar_names_are_bounded_and_unambiguous() {
        assert_eq!(compact_sidebar_name("short.zip"), "short.zip");
        assert_eq!(
            compact_sidebar_name("native-visual-fixture.zip"),
            "native-vis…"
        );
        assert!(compact_sidebar_name("Дуже довга назва архіву.zip").ends_with('…'));
        assert!(compact_sidebar_name("内容很长的文件名称.zip").ends_with('…'));
    }
    #[test]
    fn create_sheet_preserves_archive_navigation_and_selection_context() {
        let mut studio = StudioState {
            page: StudioPage::Archive,
            view: StudioView::Columns,
            search_expanded: true,
            forward: vec![2, 3],
            ..Default::default()
        };
        studio.present_create();
        assert_eq!(studio.sheet, Some(StudioSheet::Create));
        assert_eq!(studio.page, StudioPage::Archive);
        assert_eq!(studio.view, StudioView::Columns);
        assert!(studio.search_expanded);
        assert_eq!(studio.forward, vec![2, 3]);
        studio.sheet = None;
        assert_eq!(studio.page, StudioPage::Archive);
    }
    #[test]
    fn column_intent_only_selects_exact_returned_child() {
        let intent = ColumnIntent {
            job: 11,
            generation: 5,
            session: 8,
            folder: 6,
            target: RowTarget::Entry(13),
        };
        let row = |target| BrowserRow {
            target,
            name: "ordinary".into(),
            detail: String::new(),
            size: None,
            compressed_size: None,
            method: None,
            supported: true,
        };
        let mut page = BrowserPage {
            session: 8,
            location: Location::Folder(6),
            breadcrumbs: vec![],
            rows: vec![row(RowTarget::Entry(2)), row(RowTarget::Entry(13))],
            offset: 0,
            total: 2,
        };
        assert_eq!(intent.index(11, 5, &page), Some(1));
        assert_eq!(intent.index(12, 5, &page), None);
        assert_eq!(intent.index(11, 6, &page), None);
        page.session = 9;
        assert_eq!(intent.index(11, 5, &page), None);
        page.session = 8;
        page.location = Location::Folder(7);
        assert_eq!(intent.index(11, 5, &page), None);
        page.location = Location::Folder(6);
        page.offset = 1;
        assert_eq!(intent.index(11, 5, &page), None);
        page.offset = 0;
        page.rows.pop();
        assert_eq!(intent.index(11, 5, &page), None);
    }
    #[test]
    fn grid_arrows_follow_responsive_columns_and_clamp() {
        assert_eq!(
            grid_navigation("down", 2, 36, 6),
            Some(BrowserNavigation::Move(8))
        );
        assert_eq!(
            grid_navigation("up", 8, 36, 6),
            Some(BrowserNavigation::Move(2))
        );
        assert_eq!(
            grid_navigation("left", 2, 36, 4),
            Some(BrowserNavigation::Move(1))
        );
        assert_eq!(
            grid_navigation("right", 34, 36, 6),
            Some(BrowserNavigation::Move(35))
        );
        assert_eq!(
            grid_navigation("down", 34, 36, 6),
            Some(BrowserNavigation::Move(35))
        );
        assert_eq!(
            grid_navigation("pageup", 2, 36, 6),
            Some(BrowserNavigation::PreviousPage)
        );
        assert_eq!(grid_navigation("down", 0, 0, 6), None);
    }
    #[test]
    fn bounded_wrapped_grid_content_extent_is_explicit() {
        assert_eq!(grid_content_height(0, 7, 10.), 18.);
        assert_eq!(grid_content_height(7, 7, 10.), 12. + GRID_ROW_PITCH);
        assert_eq!(grid_content_height(112, 7, 10.), 12. + 16. * GRID_ROW_PITCH);
        assert!(grid_content_height(112, 7, 10.) > 560.);
    }
    #[test]
    fn compact_finder_geometry_preserves_visible_archive_routes() {
        assert_eq!(
            window_geometry(1920., 1243.),
            (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT, 723., 400.)
        );
        let regular = StudioLayout::new(1000., 560.);
        assert_eq!(
            regular.sidebar,
            if cfg!(target_os = "macos") {
                150.
            } else {
                163.
            }
        );
        assert_eq!(window_geometry(850., 500.).0, 802.);
        let l = StudioLayout::new(920., 436.);
        assert_eq!(l.sidebar, 150.);
        assert_eq!(l.chrome, 52.);
        assert_eq!(TRAFFIC_LIGHT_ORIGIN, 19.);
        assert_eq!(l.footer, 26.);
        assert!(l.can_show_search());
        assert_eq!(l.archive_split(StudioView::Grid, false), (770., 0.));
        let (columns, tile) = l.grid_geometry(false);
        assert_eq!(columns, 6);
        assert!((tile + GRID_GAP - GRID_PITCH).abs() < 2.);
        let (left, right) = l.archive_split(StudioView::Grid, true);
        assert!(right >= 230. && left >= 330.);
        assert!((left + right - l.content).abs() < 0.1);
        let small = StudioLayout::new(723., 400.);
        assert!(small.can_show_search());
        assert!(small.grid_geometry(false).0 >= 4);
        assert!(small.archive_split(StudioView::Columns, false).1 >= 230.);
        assert!(window_geometry(800., 480.).0 <= 800.);
    }
}
