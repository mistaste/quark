//! Native Studio pages and contextual sheets. All archive operations use UiModel and the
//! existing backend. Path selectors are native; display metadata is never used as a path.
use super::studio_shell::{
    detail, format_size_ru, studio_button, studio_icon, StudioLayout, StudioSheet,
};
use super::*;
use crate::format_contract::{
    creation_archive_kind, AdditionalCreateIntent, ArchiveKind, CreateKind, CreationInputs,
    OuterIntegrity, OutputMode, PreviewIntegrity, VerifiedIntegrity,
};
use crate::system_appearance::{
    DisplayPreference, MotionPreference, ThemeAppearance, TransparencyPreference,
};
use gpui::{rgba, AnyElement, FontWeight};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum SettingsSection {
    #[default]
    General,
    Appearance,
    Accessibility,
    Formats,
    About,
}
impl SettingsSection {
    fn label(self) -> &'static str {
        match self {
            Self::General => crate::i18n::tr(crate::i18n::Key::K039),
            Self::Appearance => crate::i18n::tr(crate::i18n::Key::K040),
            Self::Accessibility => crate::i18n::tr(crate::i18n::Key::K041),
            Self::Formats => crate::i18n::tr(crate::i18n::Key::K042),
            Self::About => crate::i18n::tr(crate::i18n::Key::K043),
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Self::General => "sliders",
            Self::Appearance => "palette",
            Self::Accessibility => "universal-access",
            Self::Formats => "archive",
            Self::About => "info-circle",
        }
    }
}

pub(super) struct StudioPagesState {
    inputs: Vec<PathBuf>,
    input_sizes: crate::selected_inputs::InputSizeState,
    output: Option<PathBuf>,
    excluded_inputs: std::collections::BTreeSet<PathBuf>,
    folder_inputs: std::collections::BTreeSet<PathBuf>,
    preset: CreatePreset,
    create_kind: CreateKind,
    format_picker_open: bool,
    format_chooser_focus: Option<FocusHandle>,
    settings: SettingsSection,
    cancel_id: Option<JobId>,
    verify_session: Option<SessionId>,
    history_result: Option<OperationOutcome>,
    pub(super) open_after_create: bool,
    extract_request: Option<Request>,
}
impl Default for StudioPagesState {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            input_sizes: Default::default(),
            output: None,
            excluded_inputs: Default::default(),
            folder_inputs: Default::default(),
            preset: CreatePreset::Standard,
            create_kind: CreateKind::Zip,
            format_picker_open: false,
            format_chooser_focus: None,
            settings: SettingsSection::General,
            cancel_id: None,
            verify_session: None,
            history_result: None,
            open_after_create: false,
            extract_request: None,
        }
    }
}
impl StudioPagesState {
    pub(super) fn capture_verify(&mut self, session: SessionId) {
        self.reset_context();
        self.verify_session = Some(session);
    }
    pub(super) fn capture_cancel(&mut self, id: JobId) {
        self.reset_context();
        self.cancel_id = Some(id);
    }
    fn verify_target(&self, current: Option<SessionId>) -> Option<SessionId> {
        self.verify_session
            .filter(|session| current == Some(*session))
    }
    fn cancel_target(
        &self,
        active: Option<JobId>,
        pending: impl Iterator<Item = JobId>,
    ) -> Option<JobId> {
        self.cancel_id
            .filter(|id| active == Some(*id) || pending.into_iter().any(|queued| queued == *id))
    }
    pub(super) fn dismiss_format_picker(&mut self, window: &mut Window) -> bool {
        if !self.format_picker_open {
            return false;
        }
        self.format_picker_open = false;
        if let Some(focus) = &self.format_chooser_focus {
            window.focus(focus);
        }
        true
    }
    pub(super) fn reset_context(&mut self) {
        self.format_picker_open = false;
        self.cancel_id = None;
        self.verify_session = None;
        self.history_result = None;
        self.extract_request = None;
    }
}
fn title(value: impl Into<SharedString>, p: StudioPalette) -> Div {
    div()
        .text_size(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(p.text))
        .child(value.into())
}
fn section(value: impl Into<SharedString>, p: StudioPalette) -> Div {
    div()
        .text_size(px(if cfg!(target_os = "macos") { 13. } else { 15. }))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(p.text))
        .child(value.into())
}
fn caption(value: impl Into<SharedString>, p: StudioPalette) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(p.muted))
        .child(value.into())
}
fn box_surface(p: StudioPalette) -> Div {
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(p.line))
        .bg(rgb(p.paper))
        .overflow_hidden()
}
fn row(p: StudioPalette) -> Div {
    div()
        .min_h(px(29.))
        .px(px(8.))
        .py(px(3.))
        .flex()
        .items_center()
        .gap(px(7.))
        .border_b_1()
        .border_color(rgb(p.line))
        .text_color(rgb(p.text))
        .text_size(px(13.))
}
fn name_cell(name: impl Into<SharedString>, icon: &'static str, p: StudioPalette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(studio_icon(icon, 16., p.accent))
        .child(div().flex_1().min_w_0().truncate().child(name.into()))
}
fn cell(value: impl Into<SharedString>, w: f32, p: StudioPalette) -> Div {
    div()
        .w(px(w))
        .flex_shrink_0()
        .truncate()
        .text_size(px(12.))
        .text_color(rgb(p.muted))
        .child(value.into())
}
fn tag(value: impl Into<SharedString>, ink: u32, p: StudioPalette) -> Div {
    div()
        .rounded(px(99.))
        .bg(rgb(p.panel))
        .text_color(rgb(ink))
        .px(px(7.))
        .py(px(2.))
        .text_size(px(12.))
        .child(value.into())
}
fn empty(icon: &'static str, heading: &'static str, body: &'static str, p: StudioPalette) -> Div {
    div()
        .w_full()
        .min_h(px(120.))
        .p(px(10.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(9.))
        .when(!cfg!(target_os = "macos"), |d| {
            d.rounded(px(12.))
                .border_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.paper))
        })
        .child(studio_icon(icon, 28., p.muted))
        .child(section(heading, p))
        .child(caption(body, p))
}
fn note(value: impl Into<SharedString>, p: StudioPalette) -> Div {
    div()
        .rounded(px(9.))
        .bg(rgb(p.soft))
        .px(px(8.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(rgb(p.muted))
        .child(value.into())
}
fn field(value: impl Into<SharedString>, p: StudioPalette) -> Div {
    div()
        .h(px(if cfg!(target_os = "macos") { 26. } else { 28. }))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(if cfg!(target_os = "macos") {
            p.line
        } else {
            p.control_border
        }))
        .bg(rgb(p.paper))
        .flex()
        .items_center()
        .px(px(10.))
        .text_size(px(13.))
        .text_color(rgb(p.text))
        .truncate()
        .child(value.into())
}
fn setting(
    label: &'static str,
    desc: &'static str,
    control: impl IntoElement,
    p: StudioPalette,
) -> Div {
    div()
        .w_full()
        .min_h(px(43.))
        .px(px(9.))
        .py(px(6.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .border_b_1()
        .border_color(rgb(p.line))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(p.text))
                        .child(label),
                )
                .child(caption(desc, p)),
        )
        .child(control)
}
fn leaf(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}
fn relative_date(value: SystemTime) -> String {
    let age = SystemTime::now()
        .duration_since(value)
        .unwrap_or_default()
        .as_secs();
    match age {
        0..=59 => crate::i18n::tr(crate::i18n::Key::K044).into(),
        60..=3599 => crate::ui_fmt!(K045, crate::i18n::num(age / 60)),
        3600..=86399 => crate::ui_fmt!(K046, crate::i18n::num(age / 3600)),
        _ => crate::ui_fmt!(K047, crate::i18n::num(age / 86400)),
    }
}
fn duration_label(value: Option<Duration>) -> String {
    value
        .map(|v| crate::ui_fmt!(K048, crate::i18n::decimal(v.as_secs_f64(), 1)))
        .unwrap_or_else(|| "—".into())
}
fn create_formats() -> [(CreateKind, &'static str, &'static str); 11] {
    use CreateKind::*;
    [
        (Zip, "ZIP / ZIP64", "Archive.zip"),
        (TarUstar, "TAR (USTAR)", "Archive.tar"),
        (TarPax, "TAR (PAX)", "Archive.tar"),
        (Gzip, "GZIP", "File.gz"),
        (Zstd, "Zstandard", "File.zst"),
        (TarGzipUstar, "TAR.GZ (USTAR)", "Archive.tar.gz"),
        (TarGzipPax, "TAR.GZ (PAX)", "Archive.tar.gz"),
        (TarZstdUstar, "TAR.ZST (USTAR)", "Archive.tar.zst"),
        (TarZstdPax, "TAR.ZST (PAX)", "Archive.tar.zst"),
        (
            Rar5Store,
            crate::i18n::tr(crate::i18n::Key::K049),
            "Archive.rar",
        ),
        (
            Rar5Compressed,
            crate::i18n::tr(crate::i18n::Key::K456),
            "Archive.rar",
        ),
    ]
}
fn create_suggestion(kind: CreateKind) -> &'static str {
    create_formats()
        .iter()
        .find(|(k, _, _)| *k == kind)
        .map_or("Archive.zip", |(_, _, s)| *s)
}
fn kind_label(kind: ArchiveKind) -> &'static str {
    match kind {
        ArchiveKind::Zip => "ZIP / ZIP64",
        ArchiveKind::Tar => "TAR",
        ArchiveKind::Gzip => "GZIP",
        ArchiveKind::Zstd => "Zstandard",
        ArchiveKind::TarGzip => "TAR.GZ",
        ArchiveKind::TarZstd => "TAR.ZST",
        ArchiveKind::Rar5 => "RAR5",
    }
}
fn outer_label(outer: OuterIntegrity) -> &'static str {
    match outer {
        OuterIntegrity::GzipCrcAndIsize => crate::i18n::tr(crate::i18n::Key::K050),
        OuterIntegrity::ZstdFrameChecksum => crate::i18n::tr(crate::i18n::Key::K051),
        OuterIntegrity::ZstdNoFrameChecksum => crate::i18n::tr(crate::i18n::Key::K052),
    }
}
fn integrity_label(integrity: VerifiedIntegrity) -> String {
    match integrity {
        VerifiedIntegrity::ZipCrcAndSize => crate::i18n::tr(crate::i18n::Key::K053).into(),
        VerifiedIntegrity::Rar5CrcAndSize => crate::i18n::tr(crate::i18n::Key::K054).into(),
        VerifiedIntegrity::StreamComplete(outer) => outer_label(outer).into(),
        VerifiedIntegrity::TarStructureOnly { outer } => crate::ui_fmt!(
            K055,
            outer
                .map(|s| format!("{} ", outer_label(s)))
                .unwrap_or_default()
        ),
    }
}
fn presets() -> [(CreatePreset, &'static str); 5] {
    [
        (
            CreatePreset::Standard,
            crate::i18n::tr(crate::i18n::Key::K056),
        ),
        (CreatePreset::Fast, crate::i18n::tr(crate::i18n::Key::K057)),
        (CreatePreset::Store, crate::i18n::tr(crate::i18n::Key::K058)),
        (
            CreatePreset::ExperimentalFast,
            crate::i18n::tr(crate::i18n::Key::K059),
        ),
        (
            CreatePreset::Parallel,
            crate::i18n::tr(crate::i18n::Key::K060),
        ),
    ]
}
fn preset_description(preset: CreatePreset) -> &'static str {
    match preset {
        CreatePreset::Standard => crate::i18n::tr(crate::i18n::Key::K061),
        CreatePreset::Fast => crate::i18n::tr(crate::i18n::Key::K062),
        CreatePreset::Store => crate::i18n::tr(crate::i18n::Key::K063),
        CreatePreset::ExperimentalFast => crate::i18n::tr(crate::i18n::Key::K064),
        CreatePreset::Parallel => crate::i18n::tr(crate::i18n::Key::K065),
    }
}
fn operation_label(kind: OperationKind) -> &'static str {
    match kind {
        OperationKind::Extract => crate::i18n::tr(crate::i18n::Key::K066),
        OperationKind::ExtractFile => crate::i18n::tr(crate::i18n::Key::K067),
        OperationKind::Create => crate::i18n::tr(crate::i18n::Key::K068),
        OperationKind::CreateParallel => crate::i18n::tr(crate::i18n::Key::K069),
        OperationKind::CreateMixed => crate::i18n::tr(crate::i18n::Key::K070),
        OperationKind::Verify => crate::i18n::tr(crate::i18n::Key::K071),
    }
}

fn operation_title(kind: OperationKind, subject: Option<&str>) -> String {
    match subject {
        Some(subject) if !subject.is_empty() => format!("{} · {subject}", operation_label(kind)),
        _ => operation_label(kind).to_owned(),
    }
}

fn request_title(request: &Request, subject: Option<&str>) -> String {
    OperationKind::of(request)
        .map(|kind| operation_title(kind, subject))
        .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K072).into())
}

impl Desktop {
    pub(super) fn compact_operation_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.appearance.palette();
        let job = self
            .model
            .job(JobClass::Write)
            .or_else(|| self.model.job(JobClass::Browse))
            .cloned();
        let mut content = div()
            .id("compact-operation-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.));
        let title = if let Some(job) = job.as_ref() {
            let progress = job.control.progress();
            let headline = request_title(&job.request, job.subject());
            let cancelled = job.control.is_cancelled();
            let paused = job.control.pause_requested();
            let quantity = if let Some(total) = progress.total_bytes {
                format!(
                    "{} / {}",
                    format_size_ru(progress.completed_bytes),
                    format_size_ru(total)
                )
            } else {
                format_size_ru(progress.completed_bytes)
            };
            let metrics = self.progress_tracker.metrics;
            let rate = metrics
                .bytes_per_second
                .map(|rate| crate::ui_fmt!(K073, format_size_ru(rate as u64)))
                .unwrap_or_else(|| "—".into());
            let eta = metrics
                .eta
                .map(|eta| crate::ui_fmt!(K074, crate::i18n::num(eta.as_secs())))
                .unwrap_or_else(|| "—".into());
            let ratio = progress
                .total_bytes
                .filter(|total| *total > 0)
                .map(|total| (progress.completed_bytes as f32 / total as f32).clamp(0., 1.));
            content = content
                .child(title(headline, p))
                .child(caption(
                    if cancelled {
                        crate::i18n::tr(crate::i18n::Key::K075).into()
                    } else if paused {
                        crate::i18n::tr(crate::i18n::Key::K076).into()
                    } else {
                        crate::i18n::phase(&progress.phase).to_owned()
                    },
                    p,
                ))
                .child(
                    div()
                        .h(px(8.))
                        .w_full()
                        .rounded(px(6.))
                        .bg(rgb(p.line))
                        .children(ratio.map(|ratio| {
                            div()
                                .h_full()
                                .w(relative(ratio))
                                .rounded(px(6.))
                                .bg(rgb(p.accent))
                        })),
                )
                .child(caption(
                    if ratio.is_none() {
                        crate::ui_fmt!(K077, quantity)
                    } else {
                        quantity
                    },
                    p,
                ))
                .children(progress.files_total.map(|total| {
                    caption(
                        crate::ui_fmt!(
                            K078,
                            crate::i18n::num(progress.files_processed),
                            crate::i18n::num(total)
                        ),
                        p,
                    )
                }))
                .child(caption(
                    crate::i18n::template(
                        crate::i18n::Key::K079,
                        &[],
                        &[("rate", rate.clone()), ("eta", eta.clone())],
                    ),
                    p,
                ))
                .child(caption(
                    crate::ui_fmt!(
                        K080,
                        crate::i18n::num(metrics.wall.as_secs()),
                        crate::i18n::num(metrics.without_pause_request.as_secs())
                    ),
                    p,
                ));
            for member in progress.active_members.iter().take(8) {
                content = content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(caption(member.name.clone(), p))
                        .child(caption(
                            if let Some(total) = member.total_bytes {
                                format!(
                                    "{} / {}",
                                    format_size_ru(member.completed_bytes),
                                    format_size_ru(total)
                                )
                            } else {
                                format_size_ru(member.completed_bytes)
                            },
                            p,
                        ))
                        .children(member.total_bytes.filter(|n| *n > 0).map(|n| {
                            div()
                                .h(px(4.))
                                .w_full()
                                .rounded(px(5.))
                                .bg(rgb(p.line))
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(
                                            (member.completed_bytes as f32 / n as f32)
                                                .clamp(0., 1.),
                                        ))
                                        .bg(rgb(p.accent)),
                                )
                        })),
                );
            }
            if paused {
                content = content.child(caption(crate::i18n::tr(crate::i18n::Key::K081), p));
            }
            crate::ui_fmt!(
                K082,
                ratio
                    .map(|value| format!("{:.0}%", value * 100.))
                    .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K083).into())
            )
        } else {
            let label = if self.dialog {
                crate::i18n::tr(crate::i18n::Key::K084).to_owned()
            } else if self.shell_startup.is_some() {
                crate::i18n::tr(crate::i18n::Key::K085).to_owned()
            } else {
                match &self.model.notice {
                    Some(
                        Notice::Completed(done)
                        | Notice::AdditionalCreated {
                            completed: done, ..
                        },
                    ) => crate::ui_fmt!(
                        K086,
                        done.output
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K087).into())
                    ),
                    Some(Notice::AdditionalExtracted { extracted, .. }) => crate::ui_fmt!(
                        K086,
                        extracted
                            .output
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K088).into())
                    ),
                    Some(Notice::Verified(_) | Notice::AdditionalVerified { .. }) => {
                        crate::i18n::tr(crate::i18n::Key::K089).into()
                    }
                    Some(Notice::Error(error)) => error.presentation(),
                    Some(Notice::Cancelled) => crate::i18n::tr(crate::i18n::Key::K090).into(),
                    None => crate::i18n::tr(crate::i18n::Key::K091).into(),
                }
            };
            content = content.child(title("Quark", p)).child(caption(label, p));
            crate::i18n::tr(crate::i18n::Key::K092).into()
        };
        if self.compact_title != title {
            window.set_window_title(&title);
            self.compact_title = title;
        }
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(7.))
            .p(px(12.));
        if let Some(job) = job {
            let id = job.id;
            let class = if self.model.job(JobClass::Write).is_some_and(|j| j.id == id) {
                JobClass::Write
            } else {
                JobClass::Browse
            };
            if class == JobClass::Write {
                buttons = buttons.child(studio_button(
                    "compact-pause",
                    if job.control.pause_requested() {
                        crate::i18n::tr(crate::i18n::Key::K093)
                    } else {
                        crate::i18n::tr(crate::i18n::Key::K094)
                    },
                    None,
                    false,
                    !job.control.is_cancelled(),
                    p,
                    cx.listener(move |v, _, _, cx| {
                        if v.model.toggle_pause(class, id) {
                            cx.notify();
                        }
                    }),
                ));
            }
            buttons = buttons.child(studio_button(
                "compact-cancel",
                crate::i18n::tr(crate::i18n::Key::K095),
                None,
                false,
                !job.control.is_cancelled(),
                p,
                cx.listener(move |v, _, _, cx| {
                    if v.model.job(class).is_some_and(|job| job.id == id) {
                        v.model.cancel(class);
                        cx.notify();
                    }
                }),
            ));
        }
        buttons = buttons
            .child(studio_button(
                "compact-background",
                crate::i18n::tr(crate::i18n::Key::K096),
                None,
                false,
                true,
                p,
                cx.listener(|_, _, window, _| window.minimize_window()),
            ))
            .child(studio_button(
                "compact-open-app",
                crate::i18n::tr(crate::i18n::Key::K097),
                None,
                true,
                true,
                p,
                cx.listener(|v, _, window, cx| {
                    // One model and one backend owner: expand this same window,
                    // never restart or duplicate its job.
                    v.compact_progress = false;
                    v.studio.page = StudioPage::Operations;
                    let (display_width, display_height) = cx
                        .primary_display()
                        .map(|display| {
                            let bounds = display.bounds();
                            (f32::from(bounds.size.width), f32::from(bounds.size.height))
                        })
                        .unwrap_or((1920., 1243.));
                    let (width, height, _, _) =
                        super::studio_shell::window_geometry(display_width, display_height);
                    window.resize(size(px(width), px(height)));
                    window.set_window_title("Quark");
                    cx.notify();
                }),
            ));
        div()
            .id("compact-operation-window")
            .track_focus(&self.browser_focus)
            .tab_index(0)
            .tab_stop(true)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab"
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.platform
                {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev();
                    } else {
                        window.focus_next();
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.surface))
            .text_color(rgb(p.text))
            .pt(px(36.))
            .child(content)
            .child(buttons)
            .into_any_element()
    }
    pub(super) fn studio_non_archive(
        &mut self,
        layout: StudioLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.appearance.palette();
        let (heading, desc, body) = match self.studio.page {
            StudioPage::Create => (
                crate::i18n::tr(crate::i18n::Key::K098),
                crate::i18n::tr(crate::i18n::Key::K099),
                self.studio_create(layout, cx),
            ),
            StudioPage::Open => (
                crate::i18n::tr(crate::i18n::Key::K100),
                crate::i18n::tr(crate::i18n::Key::K101),
                self.studio_recent(layout, cx),
            ),
            StudioPage::Recent => (
                crate::i18n::tr(crate::i18n::Key::K102),
                crate::i18n::tr(crate::i18n::Key::K103),
                self.studio_recent(layout, cx),
            ),
            StudioPage::Operations => (
                crate::i18n::tr(crate::i18n::Key::K104),
                crate::i18n::tr(crate::i18n::Key::K105),
                self.studio_operations(cx),
            ),
            StudioPage::History => (
                crate::i18n::tr(crate::i18n::Key::K106),
                crate::i18n::tr(crate::i18n::Key::K107),
                self.studio_history(layout, cx),
            ),
            StudioPage::Settings => (
                crate::i18n::tr(crate::i18n::Key::K108),
                crate::i18n::tr(crate::i18n::Key::K109),
                self.studio_settings(layout, cx),
            ),
            StudioPage::Archive => (
                crate::i18n::tr(crate::i18n::Key::K110),
                "",
                empty(
                    "archive",
                    crate::i18n::tr(crate::i18n::Key::K111),
                    crate::i18n::tr(crate::i18n::Key::K112),
                    p,
                )
                .into_any_element(),
            ),
        };
        div()
            .id("studio-page-scroll")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .bg(rgb(p.surface))
            .px(px(if layout.compact { 10. } else { 14. }))
            .py(px(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .when(
                        !cfg!(target_os = "macos")
                            || !matches!(self.studio.page, StudioPage::Open | StudioPage::Recent),
                        |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .when(!cfg!(target_os = "macos"), |d| {
                                        d.child(title(heading, p))
                                    })
                                    .child(caption(desc, p)),
                            )
                        },
                    )
                    .child(body),
            )
            .into_any_element()
    }
    fn studio_create_single_stream(&self) -> bool {
        self.model
            .format_catalog()
            .capabilities(creation_archive_kind(self.pages.create_kind))
            .is_some_and(|c| c.creation_inputs == CreationInputs::OneRegularFile)
    }
    fn studio_create_inputs_valid(&self) -> bool {
        let mut inputs = self
            .pages
            .inputs
            .iter()
            .filter(|path| !self.pages.excluded_inputs.contains(*path));
        let Some(first) = inputs.next() else {
            return false;
        };
        !self.studio_create_single_stream()
            || (!self.pages.folder_inputs.contains(first) && inputs.next().is_none())
    }
    fn accepts_file_drop(&self, into_create: bool) -> bool {
        if self.dialog
            || self.probe
            || self.model.is_busy(JobClass::Write)
            || self.model.is_opening()
            || !self.model.pending_operations().is_empty()
        {
            return false;
        }
        if into_create {
            self.studio.sheet == Some(StudioSheet::Create)
        } else {
            self.studio.sheet.is_none() && self.command_state(false).allows(Command::Create)
        }
    }

    pub(super) fn studio_accept_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let into_create = self.studio.sheet == Some(StudioSheet::Create);
        if !self.accepts_file_drop(into_create) {
            self.error(
                UiError::new(
                    ErrorKind::Invalid,
                    crate::i18n::source(crate::i18n::Key::K113),
                ),
                cx,
            );
            return;
        }
        let catalog = self.model.format_catalog();
        self.dialog = true;
        let work = cx
            .background_executor()
            .spawn(async move { crate::external_drop::classify(paths, catalog, into_create) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.dialog = false;
                if !view.accepts_file_drop(into_create) {
                    view.error(
                        UiError::new(
                            ErrorKind::Invalid,
                            crate::i18n::source(crate::i18n::Key::K114),
                        ),
                        cx,
                    );
                    return;
                }
                match result {
                    Err(error) => view.error(error, cx),
                    Ok(crate::external_drop::DropIntent::Open(path)) => {
                        if view.command_state(false).allows(Command::Open) {
                            view.start(Request::Open { path }, cx);
                        } else {
                            view.error(
                                UiError::new(
                                    ErrorKind::Invalid,
                                    crate::i18n::source(crate::i18n::Key::K007),
                                ),
                                cx,
                            );
                        }
                    }
                    Ok(crate::external_drop::DropIntent::Create(items)) => {
                        if !view.accepts_file_drop(into_create) {
                            view.error(
                                UiError::new(
                                    ErrorKind::Invalid,
                                    crate::i18n::source(crate::i18n::Key::K115),
                                ),
                                cx,
                            );
                            return;
                        }
                        // Do not silently discard a user's draft or change their selected format.
                        if view.studio_create_single_stream()
                            && (items.len() != 1 || items[0].1 || !view.pages.inputs.is_empty())
                        {
                            view.error(
                                UiError::new(
                                    ErrorKind::Invalid,
                                    crate::i18n::source(crate::i18n::Key::K116),
                                ),
                                cx,
                            );
                            return;
                        }
                        if let Err(error) =
                            crate::external_drop::validate_merge(&view.pages.inputs, &items)
                        {
                            view.error(error, cx);
                            return;
                        }
                        for (path, folder) in items {
                            if folder {
                                view.pages.folder_inputs.insert(path.clone());
                            } else {
                                view.pages.folder_inputs.remove(&path);
                            }
                            view.pages.excluded_inputs.remove(&path);
                            if !view.pages.inputs.contains(&path) {
                                view.pages.inputs.push(path);
                            }
                        }
                        view.refresh_create_sizes(cx);
                        if !into_create {
                            view.studio_go(StudioPage::Create, window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn studio_pick_inputs(&mut self, folders: bool, cx: &mut Context<Self>) {
        let single = self.studio_create_single_stream();
        if self.dialog || self.probe || (single && folders) {
            return;
        }
        self.dialog = true;
        let pick = cx.prompt_for_paths(Self::prompt_options(
            !folders,
            folders,
            !single,
            if folders {
                crate::i18n::tr(crate::i18n::Key::K117)
            } else {
                crate::i18n::tr(crate::i18n::Key::K118)
            },
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |v, cx| {
                v.dialog = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if single && paths.len() == 1 {
                            v.pages.inputs.clear();
                            v.pages.folder_inputs.clear();
                            v.pages.excluded_inputs.clear();
                        }
                        for path in paths {
                            if folders {
                                v.pages.folder_inputs.insert(path.clone());
                            }
                            v.pages.excluded_inputs.remove(&path);
                            if !v.pages.inputs.contains(&path) {
                                v.pages.inputs.push(path);
                            }
                        }
                        v.refresh_create_sizes(cx);
                        cx.notify();
                    }
                    Ok(Ok(None)) => cx.notify(),
                    _ => v.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K119)),
                        cx,
                    ),
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn refresh_create_sizes(&mut self, cx: &mut Context<Self>) {
        self.pages.input_sizes.refresh(
            self.pages
                .inputs
                .iter()
                .take(crate::selected_inputs::INPUT_SIZE_CANDIDATE_LIMIT)
                .filter(|path| !self.pages.folder_inputs.contains(*path)),
        );
        self.dispatch_create_sizes(cx);
    }

    fn dispatch_create_sizes(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.pages.input_sizes.next() else {
            return;
        };
        let generation = job.generation;
        let backend = self.backend.clone();
        let executor = cx.background_executor().clone();
        let work = executor
            .spawn(async move { backend.inspect_selected_inputs(&job.paths, &job.control) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |view, cx| {
                view.pages.input_sizes.finish(generation, result);
                view.dispatch_create_sizes(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn studio_choose_output(&mut self, cx: &mut Context<Self>) {
        if self.dialog || self.probe {
            return;
        }
        self.dialog = true;
        let directory = self
            .pages
            .output
            .as_ref()
            .and_then(|p| p.parent())
            .or_else(|| self.pages.inputs.first().and_then(|p| p.parent()))
            .unwrap_or_else(|| Path::new("."));
        let suggestion = self
            .pages
            .output
            .as_ref()
            .map(|p| leaf(p))
            .unwrap_or_else(|| create_suggestion(self.pages.create_kind).into());
        let kind = self.pages.create_kind;
        let save = cx.prompt_for_new_path(directory, Some(&suggestion));
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |v, cx| {
                v.dialog = false;
                match result {
                    Ok(Ok(Some(path))) => {
                        if v.pages.create_kind == kind
                            && (kind == CreateKind::Zip
                                || v.model.format_catalog().open_kind(&path)
                                    == Some(creation_archive_kind(kind)))
                        {
                            v.pages.output = Some(path);
                            cx.notify();
                        } else {
                            v.pages.output = None;
                            v.error(
                                UiError::new(
                                    ErrorKind::Invalid,
                                    crate::i18n::source(crate::i18n::Key::K120),
                                ),
                                cx,
                            );
                        }
                    }
                    Ok(Ok(None)) => cx.notify(),
                    _ => v.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K024)),
                        cx,
                    ),
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn studio_create_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog || self.probe {
            return;
        }
        let inputs: Vec<_> = self
            .pages
            .inputs
            .iter()
            .filter(|p| !self.pages.excluded_inputs.contains(*p))
            .cloned()
            .collect();
        if !self.studio_create_inputs_valid() {
            return;
        }
        let Some(output) = self.pages.output.clone() else {
            self.studio_choose_output(cx);
            return;
        };
        let request = if self.pages.create_kind == CreateKind::Zip {
            Request::Create {
                inputs,
                output,
                preset: self.pages.preset,
            }
        } else {
            let intent = AdditionalCreateIntent {
                kind: self.pages.create_kind,
                inputs,
                output,
            };
            if !intent.valid_for(self.model.format_catalog()) {
                return;
            }
            Request::CreateAdditional { intent }
        };
        if self.model.is_busy(JobClass::Write) {
            if let Err(error) = self.model.enqueue_write(request) {
                self.error(error, cx);
                return;
            }
        } else {
            self.start(request, cx);
            if !self.model.is_busy(JobClass::Write) {
                return;
            }
        }
        self.studio_go(StudioPage::Operations, window, cx);
    }
    fn studio_create(&mut self, layout: StudioLayout, cx: &mut Context<Self>) -> AnyElement {
        let p = self.appearance.palette();
        let paths = self.pages.inputs.clone();
        let can_edit = !self.dialog && !self.probe;
        let split = layout.content
            >= if cfg!(target_os = "macos") {
                620.
            } else {
                700.
            };
        let show_type = !split || layout.content >= 860.;
        let selected_count = paths
            .iter()
            .filter(|p| !self.pages.excluded_inputs.contains(*p))
            .count();
        let mut files = box_surface(p).child(
            row(p)
                .bg(rgb(p.panel))
                .child(
                    div()
                        .flex_1()
                        .child(crate::i18n::tr(crate::i18n::Key::K121)),
                )
                .child(cell(crate::i18n::tr(crate::i18n::Key::K122), 70., p))
                .when(show_type, |d| {
                    d.child(cell(crate::i18n::tr(crate::i18n::Key::K123), 60., p))
                }),
        );
        for (index, path) in paths.iter().enumerate() {
            let checked = !self.pages.excluded_inputs.contains(path);
            let item = path.clone();
            let folder = self.pages.folder_inputs.contains(path);
            let kind = if folder {
                crate::i18n::tr(crate::i18n::Key::K124).into()
            } else {
                path.extension()
                    .map(|e| e.to_string_lossy().to_uppercase())
                    .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K125).into())
            };
            files = files.child(
                row(p)
                    .child(studio_button(
                        ("studio-input-check", index),
                        "",
                        Some(if checked {
                            "check-square-fill"
                        } else {
                            "square"
                        }),
                        false,
                        can_edit,
                        p,
                        cx.listener(move |v, _, _, cx| {
                            if v.pages.excluded_inputs.contains(&item) {
                                v.pages.excluded_inputs.remove(&item);
                            } else {
                                v.pages.excluded_inputs.insert(item.clone());
                            }
                            cx.notify();
                        }),
                    ))
                    .child(name_cell(
                        leaf(path),
                        if folder {
                            "folder-fill"
                        } else {
                            "file-earmark"
                        },
                        p,
                    ))
                    .child(cell(
                        self.pages
                            .input_sizes
                            .size(path)
                            .filter(|_| !folder)
                            .map(format_size_ru)
                            .unwrap_or_else(|| "—".into()),
                        70.,
                        p,
                    ))
                    .when(show_type, |d| d.child(cell(kind, 60., p))),
            );
        }
        if paths.is_empty() {
            files = files.child(
                div()
                    .h(px(if cfg!(target_os = "macos") { 34. } else { 56. }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(caption(crate::i18n::tr(crate::i18n::Key::K126), p)),
            );
        }
        let left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if cfg!(target_os = "macos") { 6. } else { 9. }))
            .child(section(crate::i18n::tr(crate::i18n::Key::K127), p))
            .child(files)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(studio_button(
                        "studio-add-files",
                        crate::i18n::tr(crate::i18n::Key::K128),
                        Some("plus"),
                        false,
                        can_edit,
                        p,
                        cx.listener(|v, _, _, cx| v.studio_pick_inputs(false, cx)),
                    ))
                    .child(studio_button(
                        "studio-add-folders",
                        crate::i18n::tr(crate::i18n::Key::K129),
                        Some("folder2-open"),
                        false,
                        can_edit && !self.studio_create_single_stream(),
                        p,
                        cx.listener(|v, _, _, cx| v.studio_pick_inputs(true, cx)),
                    ))
                    .child(studio_button(
                        "studio-clear-inputs",
                        crate::i18n::tr(crate::i18n::Key::K130),
                        Some("dash"),
                        false,
                        can_edit && !paths.is_empty(),
                        p,
                        cx.listener(|v, _, _, cx| {
                            v.pages.inputs.clear();
                            v.pages.excluded_inputs.clear();
                            v.pages.folder_inputs.clear();
                            v.refresh_create_sizes(cx);
                            cx.notify();
                        }),
                    )),
            )
            .child(div().h(px(1.)).bg(rgb(p.line)))
            .child(section(crate::i18n::tr(crate::i18n::Key::K131), p))
            .child(detail(
                crate::i18n::tr(crate::i18n::Key::K132),
                crate::i18n::num(selected_count as u64),
                p.text,
                p,
            ))
            .child(detail(
                crate::i18n::tr(crate::i18n::Key::K133),
                self.pages
                    .input_sizes
                    .total(
                        paths
                            .iter()
                            .filter(|path| !self.pages.excluded_inputs.contains(*path)),
                    )
                    .map(format_size_ru)
                    .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K134).into()),
                p.text,
                p,
            ))
            .when(!cfg!(target_os = "macos"), |d| {
                d.child(detail(
                    crate::i18n::tr(crate::i18n::Key::K135),
                    crate::i18n::tr(crate::i18n::Key::K136).into(),
                    p.text,
                    p,
                ))
            })
            .child(note(crate::i18n::tr(crate::i18n::Key::K137), p));
        let output_name = self
            .pages
            .output
            .as_ref()
            .map(|x| leaf(x))
            .unwrap_or_else(|| create_suggestion(self.pages.create_kind).into());
        let destination = self
            .pages
            .output
            .as_ref()
            .and_then(|x| x.parent())
            .map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K138).into());
        let mut buttons = div().flex().flex_wrap().gap(px(6.));
        let focus = self
            .pages
            .format_chooser_focus
            .get_or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
            .clone();
        let current_label = create_formats()
            .into_iter()
            .find(|(kind, _, _)| *kind == self.pages.create_kind)
            .map(|(_, label, _)| label)
            .unwrap_or(crate::i18n::tr(crate::i18n::Key::K139));
        let mut formats = div()
            .id("studio-format-group")
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                field(current_label, p)
                    .id("studio-format-chooser")
                    .track_focus(&focus)
                    .tab_index(0)
                    .tab_stop(can_edit)
                    .justify_between()
                    .child(studio_icon("chevron-down", 16., p.muted))
                    .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
                    .when(can_edit, |e| e.cursor_pointer())
                    .on_click(cx.listener(|v, _, _, cx| {
                        if !v.dialog && !v.probe {
                            v.pages.format_picker_open = !v.pages.format_picker_open;
                            cx.notify();
                        }
                    })),
            );
        if self.pages.format_picker_open {
            let mut options = div().flex().flex_wrap().gap(px(6.));
            for (index, (kind, label, _)) in create_formats().into_iter().enumerate() {
                if !self.model.format_catalog().accepts_create(kind) {
                    continue;
                }
                options = options.child(studio_button(
                    ("studio-create-kind", index),
                    label,
                    None,
                    self.pages.create_kind == kind,
                    can_edit,
                    p,
                    cx.listener(move |v, _, window, cx| {
                        if !v.dialog && !v.probe && v.model.format_catalog().accepts_create(kind) {
                            if v.pages.create_kind != kind {
                                v.pages.create_kind = kind;
                                v.pages.output = None;
                            }
                            v.pages.dismiss_format_picker(window);
                            cx.notify();
                        }
                    }),
                ));
            }
            formats = formats
                .child(box_surface(p).p(px(8.)).child(options))
                .on_mouse_down_out(cx.listener(|v, _, _, cx| {
                    if v.pages.format_picker_open {
                        v.pages.format_picker_open = false;
                        cx.notify();
                    }
                }));
        }
        for (index, (preset, label)) in presets().into_iter().enumerate() {
            buttons = buttons.child(studio_button(
                ("studio-preset", index),
                label,
                None,
                self.pages.preset == preset,
                can_edit,
                p,
                cx.listener(move |v, _, _, cx| {
                    v.pages.preset = preset;
                    cx.notify();
                }),
            ));
        }
        let destination_control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().flex_1().min_w_0().child(field(
                if cfg!(target_os = "macos") {
                    self.pages
                        .output
                        .as_ref()
                        .and_then(|x| x.parent())
                        .map(leaf)
                        .unwrap_or_else(|| destination.clone())
                } else {
                    destination.clone()
                },
                p,
            )))
            .child(studio_button(
                "studio-pick-output",
                crate::i18n::tr(crate::i18n::Key::K140),
                None,
                false,
                can_edit,
                p,
                cx.listener(|v, _, _, cx| v.studio_choose_output(cx)),
            ));
        let compact_row = |label: &'static str, content: AnyElement| {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(6.))
                .child(
                    div()
                        .w(px(82.))
                        .h(px(26.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .child(caption(label, p)),
                )
                .child(div().flex_1().min_w_0().child(content))
        };
        let right = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if cfg!(target_os = "macos") { 5. } else { 8. }))
            .child(section(crate::i18n::tr(crate::i18n::Key::K141), p))
            .child(if cfg!(target_os = "macos") {
                compact_row(
                    crate::i18n::tr(crate::i18n::Key::K142),
                    field(output_name, p).into_any_element(),
                )
                .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(caption(crate::i18n::tr(crate::i18n::Key::K142), p))
                    .child(field(output_name, p))
                    .into_any_element()
            })
            .child(if cfg!(target_os = "macos") {
                compact_row(
                    crate::i18n::tr(crate::i18n::Key::K143),
                    destination_control.into_any_element(),
                )
                .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(caption(crate::i18n::tr(crate::i18n::Key::K143), p))
                    .child(destination_control)
                    .into_any_element()
            })
            .child(if cfg!(target_os = "macos") {
                compact_row(
                    crate::i18n::tr(crate::i18n::Key::K144),
                    formats.into_any_element(),
                )
                .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(caption(crate::i18n::tr(crate::i18n::Key::K144), p))
                    .child(formats)
                    .into_any_element()
            })
            .when(self.pages.create_kind == CreateKind::Zip, |d| {
                d.child(caption(crate::i18n::tr(crate::i18n::Key::K145), p))
                    .child(buttons)
                    .child(note(preset_description(self.pages.preset), p))
            })
            .when(self.pages.create_kind != CreateKind::Zip, |d| {
                d.child(note(
                    if self.studio_create_single_stream() {
                        crate::i18n::tr(crate::i18n::Key::K146)
                    } else if self.pages.create_kind == CreateKind::Rar5Store {
                        crate::i18n::tr(crate::i18n::Key::K147)
                    } else if self.pages.create_kind == CreateKind::Rar5Compressed {
                        crate::i18n::tr(crate::i18n::Key::K457)
                    } else {
                        crate::i18n::tr(crate::i18n::Key::K148)
                    },
                    p,
                ))
            })
            .child(note(crate::i18n::tr(crate::i18n::Key::K149), p))
            .when(self.studio.sheet != Some(StudioSheet::Create), |d| {
                d.child(self.studio_create_actions(cx))
            });
        div()
            .flex()
            .gap(px(9.))
            .when(!split, |d| d.flex_col())
            .child(left)
            .child(right)
            .into_any_element()
    }
    fn studio_create_actions(&self, cx: &Context<Self>) -> Div {
        let p = self.appearance.palette();
        let can_edit = !self.dialog && !self.probe;
        div()
            .flex()
            .justify_end()
            .gap(px(8.))
            .child(studio_button(
                "studio-create-back",
                crate::i18n::tr(crate::i18n::Key::K150),
                None,
                false,
                true,
                p,
                cx.listener(|v, _, w, cx| {
                    if v.studio.sheet == Some(StudioSheet::Create) {
                        v.studio.sheet = None;
                        v.pages.reset_context();
                        cx.notify();
                    } else {
                        v.studio_go(StudioPage::Recent, w, cx);
                    }
                }),
            ))
            .child(studio_button(
                "studio-create-submit",
                if self.model.is_busy(JobClass::Write) {
                    crate::i18n::tr(crate::i18n::Key::K151)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K152)
                },
                Some("file-earmark-zip"),
                true,
                can_edit && self.studio_create_inputs_valid() && self.pages.output.is_some(),
                p,
                cx.listener(|v, _, w, cx| v.studio_create_request(w, cx)),
            ))
    }
    fn studio_recent(&mut self, layout: StudioLayout, cx: &mut Context<Self>) -> AnyElement {
        let p = self.appearance.palette();
        let can_open = self.command_state(false).allows(Command::Open) && !self.probe;
        let query = self.query.text().trim().to_lowercase();
        let mut recent: Vec<_> = self
            .model
            .recent_archives()
            .iter()
            .filter(|a| a.name.to_lowercase().contains(&query))
            .cloned()
            .collect();
        if self.studio.recent_sort_name {
            recent.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.path.cmp(&b.path))
            });
        }
        let open = self.model.open_archives().to_vec();
        let narrow = layout.content < 650.;
        let mut grid = div()
            .w_full()
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(6.))
            .pt(px(if cfg!(target_os = "macos") { 27. } else { 0. }));
        let mut listing = box_surface(p).child(
            row(p)
                .bg(rgb(p.panel))
                .child(
                    div()
                        .flex_1()
                        .child(crate::i18n::tr(crate::i18n::Key::K110)),
                )
                .child(cell(crate::i18n::tr(crate::i18n::Key::K122), 95., p))
                .when(!narrow, |d| {
                    d.child(cell(crate::i18n::tr(crate::i18n::Key::K153), 126., p))
                })
                .child(cell(crate::i18n::tr(crate::i18n::Key::K154), 75., p)),
        );
        for (i, archive) in recent.iter().enumerate() {
            let path = archive.path.clone();
            let active = open
                .iter()
                .find(|tab| tab.path == path)
                .map(|tab| tab.session);
            let label = if active.is_some() {
                crate::i18n::tr(crate::i18n::Key::K155)
            } else {
                "—"
            };
            let grid_path = path.clone();
            let icon = match self.model.format_catalog().open_kind(&path) {
                Some(ArchiveKind::Zip) => "file-earmark-zip",
                Some(_) => "archive",
                None => "file-earmark",
            };
            grid = grid.child(
                div()
                    .id(("studio-recent-grid", i))
                    .focusable()
                    .tab_index(0)
                    .tab_stop(can_open)
                    .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
                    .when(can_open, |e| e.cursor_pointer())
                    .hover(move |e| e.bg(rgb(p.soft)))
                    .w(px(if cfg!(target_os = "macos") {
                        119.
                    } else {
                        116.
                    }))
                    .min_h(px(if cfg!(target_os = "macos") { 124. } else { 96. }))
                    .p(px(5.))
                    .rounded(px(6.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_start()
                    .gap(px(4.))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !v.command_state(false).allows(Command::Open) || v.probe {
                            return;
                        }
                        if let Some(session) = active {
                            v.start(Request::Activate { session }, cx);
                        } else {
                            v.start(
                                Request::Open {
                                    path: grid_path.clone(),
                                },
                                cx,
                            );
                        }
                    }))
                    .child(super::studio_shell::studio_file_icon(
                        &archive.name,
                        false,
                        if cfg!(target_os = "macos") { 55. } else { 44. },
                        icon,
                        p.accent,
                    ))
                    .child(
                        div()
                            .w_full()
                            .text_size(px(13.))
                            .text_color(rgb(p.text))
                            .text_center()
                            .line_height(px(15.))
                            .line_clamp(2)
                            .child(archive.name.clone()),
                    )
                    .child(caption(
                        archive
                            .size
                            .map(format_size_ru)
                            .unwrap_or_else(|| "—".into()),
                        p,
                    )),
            );
            listing = listing.child(
                row(p)
                    .id(("studio-recent", i))
                    .focusable()
                    .tab_index(0)
                    .tab_stop(can_open)
                    .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
                    .when(can_open, |e| e.cursor_pointer())
                    .hover(move |e| e.bg(rgb(p.soft)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !v.command_state(false).allows(Command::Open) {
                            return;
                        }
                        if let Some(session) = active {
                            v.start(Request::Activate { session }, cx);
                        } else {
                            v.start(Request::Open { path: path.clone() }, cx);
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(studio_icon(icon, 16., p.accent))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(archive.name.clone()),
                            ),
                    )
                    .child(cell(
                        archive
                            .size
                            .map(format_size_ru)
                            .unwrap_or_else(|| "—".into()),
                        95.,
                        p,
                    ))
                    .when(!narrow, |d| {
                        d.child(cell(relative_date(archive.last_opened), 126., p))
                    })
                    .child(
                        div()
                            .w(px(75.))
                            .flex_shrink_0()
                            .child(tag(label, p.muted, p)),
                    ),
            );
        }
        let content = if recent.is_empty() {
            empty(
                "archive",
                if query.is_empty() {
                    crate::i18n::tr(crate::i18n::Key::K156)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K157)
                },
                if query.is_empty() {
                    crate::i18n::tr(crate::i18n::Key::K158)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K159)
                },
                p,
            )
            .child(studio_button(
                "studio-open-empty",
                crate::i18n::tr(crate::i18n::Key::K160),
                Some("folder2-open"),
                false,
                can_open,
                p,
                cx.listener(|v, _, _, cx| v.open_dialog(cx)),
            ))
            .into_any_element()
        } else if self.studio.view == StudioView::Grid {
            grid.into_any_element()
        } else {
            listing.into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .when(!cfg!(target_os = "macos"), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(section(crate::i18n::tr(crate::i18n::Key::K102), p))
                        .child(studio_button(
                            "studio-open",
                            crate::i18n::tr(crate::i18n::Key::K161),
                            Some("folder2-open"),
                            true,
                            can_open,
                            p,
                            cx.listener(|v, _, _, cx| v.open_dialog(cx)),
                        )),
                )
            })
            .child(content)
            .when(!cfg!(target_os = "macos"), |d| {
                d.child(note(crate::i18n::tr(crate::i18n::Key::K162), p))
            })
            .into_any_element()
    }
    fn studio_operations(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.appearance.palette();
        let active = self.model.job(JobClass::Write).cloned();
        let pending: Vec<_> = self.model.pending_operations().iter().cloned().collect();
        let count = usize::from(active.is_some()) + pending.len();
        let mut list = div().flex().flex_col().gap(px(8.)).child(section(
            crate::i18n::template(
                crate::i18n::Key::K163,
                &[],
                &[("count", crate::i18n::num(count as u64))],
            ),
            p,
        ));
        if let Some(job) = active {
            let progress = job.control.progress();
            let ratio = progress
                .total_bytes
                .filter(|x| *x > 0)
                .map(|x| (progress.completed_bytes as f32 / x as f32).clamp(0., 1.));
            let quantity = match progress.total_bytes {
                Some(n) => crate::ui_fmt!(
                    K164,
                    format_size_ru(progress.completed_bytes),
                    format_size_ru(n)
                ),
                None => format_size_ru(progress.completed_bytes),
            };
            let metrics = self.progress_tracker.metrics;
            let speed = metrics
                .bytes_per_second
                .map(|r| crate::ui_fmt!(K073, format_size_ru(r as u64)))
                .unwrap_or_else(|| "—".into());
            let remaining = metrics
                .eta
                .map(|eta| crate::ui_fmt!(K165, crate::i18n::num(eta.as_secs())))
                .unwrap_or_default();
            let elapsed = crate::ui_fmt!(
                K080,
                crate::i18n::num(metrics.wall.as_secs()),
                crate::i18n::num(metrics.without_pause_request.as_secs())
            );
            let id = job.id;
            list = list.child(
                box_surface(p)
                    .p(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .w(px(36.))
                            .h(px(36.))
                            .rounded(px(13.))
                            .bg(rgb(p.accent_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(studio_icon("archive", 20., p.accent)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(section(request_title(&job.request, job.subject()), p))
                            .child(caption(
                                format!("{} · {}", crate::i18n::phase(&progress.phase), quantity),
                                p,
                            ))
                            .child(caption(elapsed, p))
                            .children(progress.files_total.map(|total| {
                                caption(
                                    crate::ui_fmt!(
                                        K078,
                                        crate::i18n::num(progress.files_processed),
                                        crate::i18n::num(total)
                                    ),
                                    p,
                                )
                            }))
                            .children(progress.active_members.iter().take(8).map(|member| {
                                let bytes = member
                                    .total_bytes
                                    .map(|total| {
                                        format!(
                                            "{} / {}",
                                            format_size_ru(member.completed_bytes),
                                            format_size_ru(total)
                                        )
                                    })
                                    .unwrap_or_else(|| format_size_ru(member.completed_bytes));
                                caption(format!("{} · {}", member.name, bytes), p)
                            }))
                            .child(
                                div()
                                    .h(px(6.))
                                    .w_full()
                                    .rounded(px(9.))
                                    .bg(rgb(p.line))
                                    .children(ratio.map(|r| {
                                        div()
                                            .h_full()
                                            .w(relative(r))
                                            .rounded(px(9.))
                                            .bg(rgb(p.accent))
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .child(caption(format!("{speed}{remaining}"), p))
                                    .child(caption(
                                        ratio
                                            .map(|r| format!("{:.0}%", r * 100.))
                                            .unwrap_or_else(|| "—".into()),
                                        p,
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(7.))
                            .child(tag(
                                if job.control.is_cancelled() {
                                    crate::i18n::tr(crate::i18n::Key::K166)
                                } else if job.control.pause_requested() {
                                    crate::i18n::tr(crate::i18n::Key::K167)
                                } else {
                                    crate::i18n::tr(crate::i18n::Key::K104)
                                },
                                p.accent,
                                p,
                            ))
                            .child(studio_button(
                                "studio-pause-active",
                                if job.control.pause_requested() {
                                    crate::i18n::tr(crate::i18n::Key::K093)
                                } else {
                                    crate::i18n::tr(crate::i18n::Key::K094)
                                },
                                None,
                                false,
                                !job.control.is_cancelled(),
                                p,
                                cx.listener(move |v, _, _, cx| {
                                    if v.model.toggle_pause(JobClass::Write, id) {
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(studio_button(
                                "studio-cancel-active",
                                crate::i18n::tr(crate::i18n::Key::K095),
                                None,
                                false,
                                !job.control.is_cancelled(),
                                p,
                                cx.listener(move |v, _, _, cx| {
                                    v.pages.capture_cancel(id);
                                    v.studio.sheet = Some(StudioSheet::Cancel);
                                    cx.notify();
                                }),
                            )),
                    ),
            );
        }
        for (i, queued) in pending.iter().enumerate() {
            let id = queued.id;
            list = list.child(
                box_surface(p)
                    .p(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(studio_icon("clock-history", 20., p.muted))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(section(
                                request_title(&queued.request, queued.subject.as_deref()),
                                p,
                            ))
                            .child(caption(crate::i18n::tr(crate::i18n::Key::K168), p)),
                    )
                    .child(tag(crate::i18n::tr(crate::i18n::Key::K169), p.muted, p))
                    .child(studio_button(
                        ("studio-cancel-pending", i),
                        crate::i18n::tr(crate::i18n::Key::K095),
                        None,
                        false,
                        true,
                        p,
                        cx.listener(move |v, _, _, cx| {
                            v.pages.capture_cancel(id);
                            v.studio.sheet = Some(StudioSheet::Cancel);
                            cx.notify();
                        }),
                    )),
            );
        }
        if count == 0 {
            list = list.child(empty(
                "check-circle",
                crate::i18n::tr(crate::i18n::Key::K170),
                crate::i18n::tr(crate::i18n::Key::K171),
                p,
            ));
        }
        list.into_any_element()
    }
    fn studio_history(&mut self, layout: StudioLayout, cx: &mut Context<Self>) -> AnyElement {
        let p = self.appearance.palette();
        let narrow = layout.content < 650.;
        let query = self.query.text().trim().to_lowercase();
        let records: Vec<_> = self
            .model
            .history()
            .iter()
            .filter(|r| {
                operation_title(r.kind, r.subject.as_deref())
                    .to_lowercase()
                    .contains(&query)
            })
            .cloned()
            .collect();
        if records.is_empty() {
            return empty(
                "clock-history",
                if query.is_empty() {
                    crate::i18n::tr(crate::i18n::Key::K172)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K173)
                },
                if query.is_empty() {
                    crate::i18n::tr(crate::i18n::Key::K174)
                } else {
                    crate::i18n::tr(crate::i18n::Key::K159)
                },
                p,
            )
            .into_any_element();
        }
        let mut table = box_surface(p).child(
            row(p)
                .bg(rgb(p.panel))
                .child(
                    div()
                        .flex_1()
                        .child(crate::i18n::tr(crate::i18n::Key::K083)),
                )
                .when(!narrow, |d| {
                    d.child(cell(crate::i18n::tr(crate::i18n::Key::K175), 110., p))
                })
                .child(cell(crate::i18n::tr(crate::i18n::Key::K176), 66., p))
                .child(cell(crate::i18n::tr(crate::i18n::Key::K177), 78., p)),
        );
        for (index, rec) in records.iter().enumerate() {
            let outcome = rec.outcome.clone();
            let (state, icon, ink) = match &outcome {
                OperationOutcome::Completed(_)
                | OperationOutcome::Verified(_)
                | OperationOutcome::AdditionalVerified { .. }
                | OperationOutcome::AdditionalExtracted { .. }
                | OperationOutcome::AdditionalCreated { .. } => (
                    crate::i18n::tr(crate::i18n::Key::K178),
                    "check-circle",
                    p.success,
                ),
                OperationOutcome::Failed(_) => (
                    crate::i18n::tr(crate::i18n::Key::K179),
                    "exclamation-circle",
                    p.error,
                ),
                OperationOutcome::Cancelled => {
                    (crate::i18n::tr(crate::i18n::Key::K180), "x-circle", p.muted)
                }
            };
            table = table.child(
                row(p)
                    .id(("studio-history", index))
                    .focusable()
                    .tab_index(0)
                    .tab_stop(true)
                    .focus(move |e| e.border_1().border_color(rgb(p.focus_border)))
                    .cursor_pointer()
                    .hover(move |e| e.bg(rgb(p.soft)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.pages.reset_context();
                        v.pages.history_result = Some(outcome.clone());
                        v.studio.sheet = Some(StudioSheet::Result);
                        cx.notify();
                    }))
                    .child(name_cell(
                        operation_title(rec.kind, rec.subject.as_deref()),
                        icon,
                        p,
                    ))
                    .when(!narrow, |d| {
                        d.child(cell(relative_date(rec.finished_at), 110., p))
                    })
                    .child(cell(duration_label(rec.elapsed), 66., p))
                    .child(div().w(px(78.)).flex_shrink_0().child(tag(state, ink, p))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section(crate::i18n::tr(crate::i18n::Key::K181), p))
            .child(table)
            .into_any_element()
    }
    fn studio_settings(&mut self, layout: StudioLayout, cx: &mut Context<Self>) -> AnyElement {
        let p = self.appearance.palette();
        let mut menu = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .w(px(if layout.content < 650. { 142. } else { 156. }))
            .flex_shrink_0();
        for (i, s) in [
            SettingsSection::General,
            SettingsSection::Appearance,
            SettingsSection::Accessibility,
            SettingsSection::Formats,
            SettingsSection::About,
        ]
        .into_iter()
        .enumerate()
        {
            let selected = self.pages.settings == s;
            menu = menu.child(
                div()
                    .id(("studio-settings-section", i))
                    .focusable()
                    .tab_index(0)
                    .tab_stop(true)
                    .min_h(px(28.))
                    .px(px(10.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .cursor_pointer()
                    .bg(rgb(if selected { p.accent_bg } else { p.surface }))
                    .text_color(rgb(if selected { p.accent } else { p.text }))
                    .hover(move |e| e.bg(rgb(p.soft)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.pages.settings = s;
                        cx.notify();
                    }))
                    .child(studio_icon(
                        s.icon(),
                        14.,
                        if selected { p.accent } else { p.muted },
                    ))
                    .child(s.label()),
            );
        }
        let mut panel = box_surface(p);
        match self.pages.settings {
            SettingsSection::General => {
                panel = panel
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K182),
                        crate::i18n::tr(crate::i18n::Key::K183),
                        tag(crate::i18n::tr(crate::i18n::Key::K056), p.text, p),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K184),
                        crate::i18n::tr(crate::i18n::Key::K185),
                        studio_button(
                            "studio-default-strict",
                            if self.extraction_preset == ExtractionPreset::SyncEachFile {
                                crate::i18n::tr(crate::i18n::Key::K186)
                            } else {
                                crate::i18n::tr(crate::i18n::Key::K187)
                            },
                            None,
                            false,
                            !self.model.is_busy(JobClass::Write),
                            p,
                            cx.listener(|v, _, _, cx| {
                                if !v.dialog && !v.model.is_busy(JobClass::Write) {
                                    v.extraction_preset =
                                        if v.extraction_preset == ExtractionPreset::SyncEachFile {
                                            ExtractionPreset::OsBuffered
                                        } else {
                                            ExtractionPreset::SyncEachFile
                                        };
                                    cx.notify();
                                }
                            }),
                        ),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K188),
                        crate::i18n::tr(crate::i18n::Key::K189),
                        studio_button(
                            "studio-open-after-create",
                            if self.pages.open_after_create {
                                crate::i18n::tr(crate::i18n::Key::K190)
                            } else {
                                crate::i18n::tr(crate::i18n::Key::K191)
                            },
                            None,
                            false,
                            true,
                            p,
                            cx.listener(|v, _, _, cx| {
                                v.pages.open_after_create = !v.pages.open_after_create;
                                cx.notify();
                            }),
                        ),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K192),
                        crate::i18n::tr(crate::i18n::Key::K193),
                        tag(crate::i18n::tr(crate::i18n::Key::K194), p.success, p),
                        p,
                    ));
            }
            SettingsSection::Appearance => {
                panel = panel.child(setting(
                    crate::i18n::tr(crate::i18n::Key::K040),
                    crate::i18n::tr(crate::i18n::Key::K195),
                    tag(
                        match self.appearance.theme() {
                            ThemeAppearance::Light => crate::i18n::tr(crate::i18n::Key::K196),
                            ThemeAppearance::Dark => crate::i18n::tr(crate::i18n::Key::K197),
                        },
                        p.text,
                        p,
                    ),
                    p,
                ));
                let mut views = div().flex().gap(px(4.)).flex_wrap();
                for (i, (v, label)) in [
                    (StudioView::List, crate::i18n::tr(crate::i18n::Key::K198)),
                    (StudioView::Grid, crate::i18n::tr(crate::i18n::Key::K199)),
                    (StudioView::Columns, crate::i18n::tr(crate::i18n::Key::K200)),
                ]
                .into_iter()
                .enumerate()
                {
                    views = views.child(studio_button(
                        ("studio-setting-view", i),
                        label,
                        None,
                        v == self.studio.view,
                        true,
                        p,
                        cx.listener(move |x, _, _, cx| {
                            x.studio_set_view(v, cx);
                        }),
                    ));
                }
                panel = panel
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K201),
                        crate::i18n::tr(crate::i18n::Key::K202),
                        views,
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K203),
                        crate::i18n::tr(crate::i18n::Key::K204),
                        studio_button(
                            "studio-setting-density",
                            if self.studio.compact {
                                crate::i18n::tr(crate::i18n::Key::K205)
                            } else {
                                crate::i18n::tr(crate::i18n::Key::K206)
                            },
                            None,
                            false,
                            true,
                            p,
                            cx.listener(|v, _, _, cx| {
                                v.studio.compact = !v.studio.compact;
                                cx.notify();
                            }),
                        ),
                        p,
                    ));
            }
            SettingsSection::Accessibility => {
                let prefs = self.appearance.preferences();
                panel = panel
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K207),
                        crate::i18n::tr(crate::i18n::Key::K208),
                        tag(
                            match prefs.motion {
                                MotionPreference::Standard => {
                                    crate::i18n::tr(crate::i18n::Key::K191)
                                }
                                MotionPreference::Reduced => {
                                    crate::i18n::tr(crate::i18n::Key::K190)
                                }
                                MotionPreference::Unavailable => {
                                    crate::i18n::tr(crate::i18n::Key::K209)
                                }
                            },
                            p.text,
                            p,
                        ),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K210),
                        crate::i18n::tr(crate::i18n::Key::K211),
                        tag(
                            match prefs.transparency {
                                TransparencyPreference::Standard => {
                                    crate::i18n::tr(crate::i18n::Key::K191)
                                }
                                TransparencyPreference::Reduced => {
                                    crate::i18n::tr(crate::i18n::Key::K190)
                                }
                                TransparencyPreference::Unavailable => {
                                    crate::i18n::tr(crate::i18n::Key::K209)
                                }
                            },
                            p.text,
                            p,
                        ),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K212),
                        crate::i18n::tr(crate::i18n::Key::K213),
                        tag(
                            match prefs.contrast {
                                DisplayPreference::Standard => {
                                    crate::i18n::tr(crate::i18n::Key::K191)
                                }
                                DisplayPreference::Increased => {
                                    crate::i18n::tr(crate::i18n::Key::K190)
                                }
                                DisplayPreference::Unavailable => {
                                    crate::i18n::tr(crate::i18n::Key::K209)
                                }
                            },
                            p.text,
                            p,
                        ),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K214),
                        crate::i18n::tr(crate::i18n::Key::K215),
                        tag(crate::i18n::tr(crate::i18n::Key::K216), p.success, p),
                        p,
                    ));
            }
            SettingsSection::Formats => {
                for (kind, description) in [
                    (ArchiveKind::Zip, crate::i18n::tr(crate::i18n::Key::K217)),
                    (ArchiveKind::Tar, crate::i18n::tr(crate::i18n::Key::K218)),
                    (ArchiveKind::Gzip, crate::i18n::tr(crate::i18n::Key::K219)),
                    (ArchiveKind::Zstd, crate::i18n::tr(crate::i18n::Key::K220)),
                    (
                        ArchiveKind::TarGzip,
                        crate::i18n::tr(crate::i18n::Key::K221),
                    ),
                    (
                        ArchiveKind::TarZstd,
                        crate::i18n::tr(crate::i18n::Key::K222),
                    ),
                    (ArchiveKind::Rar5, crate::i18n::tr(crate::i18n::Key::K223)),
                ] {
                    let available = self.model.format_catalog().accepts(kind);
                    panel = panel.child(setting(
                        kind_label(kind),
                        description,
                        tag(
                            if available {
                                crate::i18n::tr(crate::i18n::Key::K216)
                            } else {
                                crate::i18n::tr(crate::i18n::Key::K139)
                            },
                            if available { p.success } else { p.muted },
                            p,
                        ),
                        p,
                    ));
                }
                let rar5_store = self
                    .model
                    .format_catalog()
                    .accepts_create(CreateKind::Rar5Store);
                panel = panel.child(setting(
                    "RAR5 Store",
                    crate::i18n::tr(crate::i18n::Key::K224),
                    tag(
                        if rar5_store {
                            crate::i18n::tr(crate::i18n::Key::K216)
                        } else {
                            crate::i18n::tr(crate::i18n::Key::K139)
                        },
                        if rar5_store { p.success } else { p.muted },
                        p,
                    ),
                    p,
                ));
                let rar5_compressed = self
                    .model
                    .format_catalog()
                    .accepts_create(CreateKind::Rar5Compressed);
                panel = panel.child(setting(
                    crate::i18n::tr(crate::i18n::Key::K456),
                    crate::i18n::tr(crate::i18n::Key::K458),
                    tag(
                        if rar5_compressed {
                            crate::i18n::tr(crate::i18n::Key::K216)
                        } else {
                            crate::i18n::tr(crate::i18n::Key::K139)
                        },
                        if rar5_compressed { p.success } else { p.muted },
                        p,
                    ),
                    p,
                ));
                panel = panel.child(setting(
                    "7z",
                    crate::i18n::tr(crate::i18n::Key::K225),
                    tag(crate::i18n::tr(crate::i18n::Key::K139), p.muted, p),
                    p,
                ));
            }
            SettingsSection::About => {
                panel = panel
                    .child(
                        div()
                            .p(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(7.))
                            .child(studio_icon("file-earmark-zip", 42., p.accent))
                            .child(title("Quark", p))
                            .child(caption(crate::i18n::tr(crate::i18n::Key::K226), p)),
                    )
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K227),
                        crate::i18n::tr(crate::i18n::Key::K228),
                        tag(env!("CARGO_PKG_VERSION"), p.text, p),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K229),
                        "GNU General Public License v3.",
                        tag("GPL-3.0-only", p.text, p),
                        p,
                    ))
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K230),
                        crate::i18n::tr(crate::i18n::Key::K231),
                        tag(crate::i18n::tr(crate::i18n::Key::K232), p.muted, p),
                        p,
                    ));
            }
        }
        div()
            .flex()
            .gap(px(8.))
            .when(layout.content < 500., |d| d.flex_col())
            .child(menu)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .child(section(self.pages.settings.label(), p))
                    .child(panel),
            )
            .into_any_element()
    }
    fn studio_stream_extract(&self) -> bool {
        self.model
            .active_format()
            .is_some_and(|f| f.capabilities.output == OutputMode::NewFile)
    }
    fn studio_strict_only(&self) -> bool {
        self.model
            .active_format()
            .is_some_and(|f| f.capabilities.strict_only)
    }
    fn studio_extract_request_matches(&self, request: &Request) -> bool {
        let session = self.model.session();
        match request {
            Request::ExtractFile {
                session: expected,
                entry,
                ..
            } => {
                session == Some(*expected)
                    && if self.studio_stream_extract() {
                        *entry == 0
                            && (self.studio.extract_all
                                || self.model.selected.contains(&RowTarget::Entry(0)))
                    } else {
                        !self.studio_strict_only()
                            && !self.studio.extract_all
                            && self
                                .model
                                .single_file_selection()
                                .is_some_and(|r| r.target == RowTarget::Entry(*entry))
                    }
            }
            Request::Extract {
                session: expected,
                selection,
                ..
            } => {
                !self.studio_stream_extract()
                    && session == Some(*expected)
                    && if self.studio.extract_all {
                        *selection == Selection::All
                    } else {
                        *selection
                            == Selection::Targets(self.model.selected.iter().copied().collect())
                    }
            }
            _ => false,
        }
    }
    fn studio_pick_extract_destination(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.model.session() else {
            return;
        };
        if self.dialog
            || self.probe
            || self.model.is_busy(JobClass::Write)
            || self.model.is_opening()
        {
            return;
        }
        self.pages.extract_request = None;
        if matches!(self.model.notice, Some(Notice::Error(_))) {
            self.model.notice = None;
        }
        self.dialog = true;
        let single = if self.studio_stream_extract() {
            if self.studio.extract_all || self.model.selected.contains(&RowTarget::Entry(0)) {
                Some((
                    0,
                    self.model
                        .page
                        .as_ref()
                        .and_then(|p| p.rows.iter().find(|r| r.target == RowTarget::Entry(0)))
                        .map(|row| suggested_filename(&row.name))
                        .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K233).into()),
                ))
            } else {
                None
            }
        } else if !self.studio_strict_only() && !self.studio.extract_all {
            self.model
                .single_file_selection()
                .and_then(|row| match row.target {
                    RowTarget::Entry(entry) => Some((entry, suggested_filename(&row.name))),
                    _ => None,
                })
        } else {
            None
        };
        if let Some((entry, suggestion)) = single {
            let directory = self
                .model
                .open_archives()
                .iter()
                .find(|t| t.session == session)
                .and_then(|t| t.path.parent())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            let save = cx.prompt_for_new_path(&directory, Some(&suggestion));
            cx.spawn(async move |this, cx| {
                let result = save.await;
                let _ = this.update(cx, |v, cx| {
                    v.dialog = false;
                    match result {
                        Ok(Ok(Some(output))) => {
                            let request = Request::ExtractFile {
                                session,
                                entry,
                                output,
                            };
                            if v.studio.sheet == Some(StudioSheet::Extract)
                                && v.studio_extract_request_matches(&request)
                            {
                                v.pages.extract_request = Some(request);
                            }
                            cx.notify();
                        }
                        Ok(Ok(None)) => cx.notify(),
                        _ => v.error(
                            UiError::new(
                                ErrorKind::Io,
                                crate::i18n::source(crate::i18n::Key::K234),
                            ),
                            cx,
                        ),
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        if self.studio_stream_extract() {
            self.dialog = false;
            cx.notify();
            return;
        }
        let selection = if self.studio.extract_all {
            Selection::All
        } else {
            Selection::Targets(self.model.selected.iter().copied().collect())
        };
        if matches!(&selection,Selection::Targets(targets) if targets.is_empty()) {
            self.dialog = false;
            cx.notify();
            return;
        }
        let preset = if self.studio_strict_only() {
            ExtractionPreset::SyncEachFile
        } else {
            self.extraction_preset
        };
        let pick = cx.prompt_for_paths(Self::prompt_options(
            false,
            true,
            false,
            crate::i18n::tr(crate::i18n::Key::K235),
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |v, cx| {
                v.dialog = false;
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        let request = Request::Extract {
                            session,
                            selection,
                            destination: paths[0].clone(),
                            preset,
                        };
                        if v.studio.sheet == Some(StudioSheet::Extract)
                            && v.studio_extract_request_matches(&request)
                        {
                            v.pages.extract_request = Some(request);
                        }
                        cx.notify();
                    }
                    Ok(Ok(None)) => cx.notify(),
                    _ => v.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K236)),
                        cx,
                    ),
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn studio_sheet(
        &mut self,
        layout: StudioLayout,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let sheet = self.studio.sheet?;
        let p = self.appearance.palette();
        if sheet == StudioSheet::Create {
            let width = (layout.width - 52.).clamp(320., 740.);
            let max_height = (layout.height - layout.chrome - 16.).max(152.);
            let sheet_layout = StudioLayout {
                width,
                content: width - 24.,
                sidebar: 0.,
                ..layout
            };
            let body = self.studio_create(sheet_layout, cx);
            let actions = self.studio_create_actions(cx);
            return Some(
                div()
                    .size_full()
                    .bg(rgba(p.shadow))
                    .flex()
                    .justify_center()
                    .items_start()
                    .pt(px(layout.chrome + 4.))
                    .child(
                        div()
                            .id("studio-sheet")
                            .track_focus(&self.sheet_focus)
                            .tab_index(0)
                            .tab_stop(true)
                            .w(px(width))
                            .max_h(px(max_height))
                            .rounded(px(14.))
                            .bg(rgb(p.paper))
                            .shadow_lg()
                            .p(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .child(section(crate::i18n::tr(crate::i18n::Key::K098), p)),
                            )
                            .child(
                                div()
                                    .id("studio-create-scroll")
                                    .max_h(px((max_height - 78.).max(60.)))
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(body),
                            )
                            .child(div().flex_shrink_0().pt(px(3.)).child(actions)),
                    )
                    .into_any_element(),
            );
        }
        if matches!(sheet, StudioSheet::ViewModes | StudioSheet::Arrange) {
            let mut options = div().flex().flex_col().gap(px(5.));
            if sheet == StudioSheet::ViewModes {
                for (index, (mode, label, icon)) in [
                    (
                        StudioView::Grid,
                        crate::i18n::tr(crate::i18n::Key::K199),
                        "grid",
                    ),
                    (
                        StudioView::List,
                        crate::i18n::tr(crate::i18n::Key::K198),
                        "list-ul",
                    ),
                    (
                        StudioView::Columns,
                        crate::i18n::tr(crate::i18n::Key::K200),
                        "layout-three-columns",
                    ),
                    (
                        StudioView::Gallery,
                        crate::i18n::tr(crate::i18n::Key::K237),
                        "gallery",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    if self.studio.page != StudioPage::Archive
                        && matches!(mode, StudioView::Columns | StudioView::Gallery)
                    {
                        continue;
                    }
                    options = options.child(studio_button(
                        ("native-view", index),
                        label,
                        Some(icon),
                        self.studio.view == mode,
                        true,
                        p,
                        cx.listener(move |v, _, _, cx| {
                            v.studio.sheet = None;
                            v.studio_set_view(mode, cx);
                            cx.notify();
                        }),
                    ));
                }
            } else {
                for (index, (name, label)) in [
                    (true, crate::i18n::tr(crate::i18n::Key::K238)),
                    (false, crate::i18n::tr(crate::i18n::Key::K239)),
                ]
                .into_iter()
                .enumerate()
                {
                    options = options.child(studio_button(
                        ("native-sort", index),
                        label,
                        None,
                        self.studio.recent_sort_name == name,
                        true,
                        p,
                        cx.listener(move |v, _, _, cx| {
                            v.studio.recent_sort_name = name;
                            v.studio.sheet = None;
                            cx.notify();
                        }),
                    ));
                }
            }
            options = options.child(studio_button(
                "native-chooser-close",
                crate::i18n::tr(crate::i18n::Key::K150),
                None,
                false,
                true,
                p,
                cx.listener(|v, _, _, cx| {
                    v.studio.sheet = None;
                    cx.notify();
                }),
            ));
            return Some(
                div()
                    .size_full()
                    .bg(rgba(p.shadow))
                    .flex()
                    .justify_end()
                    .items_start()
                    .pt(px(layout.chrome + 4.))
                    .pr(px(12.))
                    .child(
                        div()
                            .id("studio-sheet")
                            .track_focus(&self.sheet_focus)
                            .tab_index(0)
                            .tab_stop(true)
                            .w(px(205.))
                            .rounded(px(12.))
                            .bg(rgb(p.paper))
                            .p(px(8.))
                            .shadow_lg()
                            .child(options),
                    )
                    .into_any_element(),
            );
        }
        if sheet == StudioSheet::Actions {
            let can_work = !self.dialog
                && !self.probe
                && !self.model.is_busy(JobClass::Write)
                && !self.model.is_opening();
            let mut actions = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(studio_button(
                    "studio-actions-create",
                    crate::i18n::tr(crate::i18n::Key::K240),
                    Some("plus"),
                    false,
                    can_work,
                    p,
                    cx.listener(|v, _, w, cx| v.studio_go(StudioPage::Create, w, cx)),
                ))
                .child(studio_button(
                    "studio-actions-open",
                    crate::i18n::tr(crate::i18n::Key::K160),
                    Some("folder2-open"),
                    false,
                    can_work,
                    p,
                    cx.listener(|v, _, _, cx| {
                        v.studio.sheet = None;
                        v.open_dialog(cx);
                    }),
                ))
                .child(studio_button(
                    "studio-actions-settings",
                    crate::i18n::tr(crate::i18n::Key::K108),
                    Some("gear"),
                    false,
                    true,
                    p,
                    cx.listener(|v, _, w, cx| v.studio_go(StudioPage::Settings, w, cx)),
                ));
            if self.model.session().is_some() {
                actions = actions
                    .child(studio_button(
                        "studio-actions-verify",
                        crate::i18n::tr(crate::i18n::Key::K241),
                        Some("check-circle"),
                        false,
                        can_work,
                        p,
                        cx.listener(|v, _, _, cx| {
                            if let Some(session) = v.model.session() {
                                v.pages.capture_verify(session);
                                v.studio.sheet = Some(StudioSheet::Verify);
                                cx.notify();
                            }
                        }),
                    ))
                    .child(studio_button(
                        "studio-actions-extract",
                        crate::i18n::tr(crate::i18n::Key::K242),
                        Some("box-arrow-down"),
                        false,
                        can_work,
                        p,
                        cx.listener(|v, _, _, cx| {
                            v.pages.reset_context();
                            v.studio.extract_all = v.model.selected.is_empty();
                            v.studio.sheet = Some(StudioSheet::Extract);
                            cx.notify();
                        }),
                    ));
            }
            actions = actions.child(studio_button(
                "studio-actions-close",
                crate::i18n::tr(crate::i18n::Key::K243),
                None,
                false,
                true,
                p,
                cx.listener(|v, _, _, cx| {
                    v.studio.sheet = None;
                    cx.notify();
                }),
            ));
            return Some(
                div()
                    .size_full()
                    .bg(rgba(p.shadow))
                    .flex()
                    .justify_center()
                    .items_start()
                    .pt(px(16.))
                    .child(
                        div()
                            .id("studio-sheet")
                            .track_focus(&self.sheet_focus)
                            .tab_index(0)
                            .tab_stop(true)
                            .w(px(320.))
                            .rounded(px(14.))
                            .bg(rgb(p.paper))
                            .shadow_lg()
                            .p(px(12.))
                            .child(actions),
                    )
                    .into_any_element(),
            );
        }
        let mut body = div().flex().flex_col().gap(px(13.));
        if self.close_blocked {
            body = body.child(note(crate::i18n::tr(crate::i18n::Key::K244), p));
        }
        if sheet != StudioSheet::Result {
            if let Some(Notice::Error(error)) = &self.model.notice {
                body = body.child(div().text_color(rgb(p.error)).child(error.presentation()));
            }
        }
        let reopen_token = (sheet == StudioSheet::Result && self.pages.history_result.is_none())
            .then(|| self.model.reopen_source_token())
            .flatten();
        let heading;
        let mut primary = crate::i18n::tr(crate::i18n::Key::K243);
        let mut secondary = Some(crate::i18n::tr(crate::i18n::Key::K150));
        let mut enabled = true;
        match sheet {
            StudioSheet::Create
            | StudioSheet::Actions
            | StudioSheet::ViewModes
            | StudioSheet::Arrange => return None,
            StudioSheet::Extract => {
                heading = crate::ui_fmt!(
                    K245,
                    self.model
                        .archive
                        .as_ref()
                        .map(|a| a.name.as_str())
                        .unwrap_or(crate::i18n::tr(crate::i18n::Key::K246))
                );
                primary = crate::i18n::tr(crate::i18n::Key::K242);
                enabled = self.model.session().is_some()
                    && !self.dialog
                    && !self.model.is_busy(JobClass::Write);
                let strict_only = self.studio_strict_only();
                let one = self.studio_stream_extract()
                    || (!strict_only
                        && !self.studio.extract_all
                        && self.model.single_file_selection().is_some());
                let valid_request = self
                    .pages
                    .extract_request
                    .as_ref()
                    .filter(|r| self.studio_extract_request_matches(r));
                let destination = valid_request
                    .and_then(|r| match r {
                        Request::ExtractFile { output, .. } => Some(output),
                        Request::Extract { destination, .. } => Some(destination),
                        _ => None,
                    })
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K138).into());
                enabled &= valid_request.is_some();
                body = body
                    .child(caption(crate::i18n::tr(crate::i18n::Key::K247), p))
                    .child(
                        div()
                            .flex()
                            .gap(px(7.))
                            .child(studio_button(
                                "studio-extract-selected",
                                crate::i18n::tr(crate::i18n::Key::K248),
                                None,
                                !self.studio.extract_all,
                                !self.model.selected.is_empty(),
                                p,
                                cx.listener(|v, _, _, cx| {
                                    v.studio.extract_all = false;
                                    v.pages.extract_request = None;
                                    cx.notify();
                                }),
                            ))
                            .child(studio_button(
                                "studio-extract-all",
                                crate::i18n::tr(crate::i18n::Key::K249),
                                None,
                                self.studio.extract_all,
                                true,
                                p,
                                cx.listener(|v, _, _, cx| {
                                    v.studio.extract_all = true;
                                    v.pages.extract_request = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(caption(crate::i18n::tr(crate::i18n::Key::K250), p))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(field(destination, p)))
                            .child(studio_button(
                                "studio-extract-destination",
                                if one {
                                    crate::i18n::tr(crate::i18n::Key::K251)
                                } else {
                                    crate::i18n::tr(crate::i18n::Key::K140)
                                },
                                None,
                                false,
                                !self.dialog
                                    && !self.probe
                                    && (self.studio.extract_all || !self.model.selected.is_empty()),
                                p,
                                cx.listener(|v, _, _, cx| v.studio_pick_extract_destination(cx)),
                            )),
                    )
                    .child(setting(
                        crate::i18n::tr(crate::i18n::Key::K252),
                        crate::i18n::tr(crate::i18n::Key::K253),
                        studio_button(
                            "studio-sheet-strict",
                            if one
                                || strict_only
                                || self.extraction_preset == ExtractionPreset::SyncEachFile
                            {
                                crate::i18n::tr(crate::i18n::Key::K254)
                            } else {
                                crate::i18n::tr(crate::i18n::Key::K255)
                            },
                            None,
                            false,
                            !one && !strict_only,
                            p,
                            cx.listener(|v, _, _, cx| {
                                if !v.studio_strict_only() {
                                    v.toggle_extraction_durability(cx)
                                }
                            }),
                        ),
                        p,
                    ))
                    .child(note(
                        if strict_only {
                            crate::i18n::tr(crate::i18n::Key::K256)
                        } else {
                            crate::i18n::tr(crate::i18n::Key::K257)
                        },
                        p,
                    ));
                enabled &= self.studio.extract_all || !self.model.selected.is_empty();
            }
            StudioSheet::Verify => {
                heading = crate::i18n::tr(crate::i18n::Key::K241).into();
                primary = crate::i18n::tr(crate::i18n::Key::K258);
                enabled = self.pages.verify_target(self.model.session()).is_some()
                    && !self.model.is_busy(JobClass::Write)
                    && !self.model.is_opening()
                    && !self.dialog
                    && !self.probe;
                body = body
                    .child(
                        div()
                            .text_size(px(13.))
                            .child(match self.model.archive_kind() {
                                Some(ArchiveKind::Tar) => crate::i18n::tr(crate::i18n::Key::K259),
                                Some(ArchiveKind::TarGzip | ArchiveKind::TarZstd) => {
                                    crate::i18n::tr(crate::i18n::Key::K260)
                                }
                                Some(ArchiveKind::Gzip) => crate::i18n::tr(crate::i18n::Key::K261),
                                Some(ArchiveKind::Zstd) => crate::i18n::tr(crate::i18n::Key::K262),
                                Some(ArchiveKind::Rar5) => crate::i18n::tr(crate::i18n::Key::K263),
                                _ => crate::i18n::tr(crate::i18n::Key::K264),
                            }),
                    )
                    .child(note(
                        self.model
                            .archive
                            .as_ref()
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| crate::i18n::tr(crate::i18n::Key::K111).into()),
                        p,
                    ));
            }
            StudioSheet::Preview => {
                heading = crate::i18n::tr(crate::i18n::Key::K265).into();
                secondary = None;
                if let Some(job) = self.model.job(JobClass::Preview) {
                    let id = job.id;
                    body = body.child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .items_center()
                            .child(caption(
                                if job.control.pause_requested() {
                                    crate::i18n::tr(crate::i18n::Key::K266)
                                } else {
                                    crate::i18n::tr(crate::i18n::Key::K267)
                                },
                                p,
                            ))
                            .child(studio_button(
                                "preview-pause",
                                if job.control.pause_requested() {
                                    crate::i18n::tr(crate::i18n::Key::K093)
                                } else {
                                    crate::i18n::tr(crate::i18n::Key::K094)
                                },
                                None,
                                false,
                                !job.control.is_cancelled(),
                                p,
                                cx.listener(move |v, _, _, cx| {
                                    if v.model.toggle_pause(JobClass::Preview, id) {
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(studio_button(
                                "preview-cancel",
                                crate::i18n::tr(crate::i18n::Key::K095),
                                None,
                                false,
                                !job.control.is_cancelled(),
                                p,
                                cx.listener(move |v, _, _, cx| {
                                    if v.model.job(JobClass::Preview).is_some_and(|j| j.id == id) {
                                        v.model.cancel(JobClass::Preview);
                                        cx.notify();
                                    }
                                }),
                            )),
                    );
                }
                if let Some(image) = self.native_preview_image() {
                    body = body.child(
                        gpui::img(image)
                            .w_full()
                            .h(px((layout.height - 180.).clamp(120., 240.)))
                            .object_fit(gpui::ObjectFit::Contain),
                    );
                } else if let Some(preview) = &self.model.preview {
                    body = body.child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(studio_button(
                                "preview-auto",
                                crate::i18n::tr(crate::i18n::Key::K268),
                                None,
                                !self.preview_hex,
                                true,
                                p,
                                cx.listener(|v, _, _, cx| {
                                    v.set_preview_hex(false);
                                    cx.notify();
                                }),
                            ))
                            .child(studio_button(
                                "preview-hex",
                                "HEX",
                                None,
                                self.preview_hex,
                                true,
                                p,
                                cx.listener(|v, _, _, cx| {
                                    v.set_preview_hex(true);
                                    cx.notify();
                                }),
                            )),
                    );
                    body = body
                        .child(note(
                            match self.model.additional_preview_integrity {
                                Some(PreviewIntegrity::Rar5CrcAndSize) => {
                                    crate::i18n::tr(crate::i18n::Key::K269).into()
                                }
                                Some(PreviewIntegrity::TarStructureOnly { outer }) => {
                                    crate::ui_fmt!(
                                        K270,
                                        outer
                                            .map(|status| format!("{} ", outer_label(status)))
                                            .unwrap_or_default()
                                    )
                                }
                                _ if preview.crc_verified => {
                                    crate::i18n::tr(crate::i18n::Key::K271).into()
                                }
                                _ => crate::i18n::tr(crate::i18n::Key::K272).into(),
                            },
                            p,
                        ))
                        .child(self.preview_panel(
                            BrowserLayout::new(480., 360., PreviewPreference::Shown),
                            cx,
                        ));
                } else {
                    body = body.child(empty(
                        "eye",
                        crate::i18n::tr(crate::i18n::Key::K273),
                        crate::i18n::tr(crate::i18n::Key::K274),
                        p,
                    ));
                }
            }
            StudioSheet::Cancel => {
                heading = crate::i18n::tr(crate::i18n::Key::K275).into();
                primary = crate::i18n::tr(crate::i18n::Key::K276);
                secondary = Some(crate::i18n::tr(crate::i18n::Key::K093));
                enabled = self
                    .pages
                    .cancel_target(
                        self.model.job(JobClass::Write).map(|j| j.id),
                        self.model.pending_operations().iter().map(|j| j.id),
                    )
                    .is_some();
                body = body.child(
                    div()
                        .text_size(px(13.))
                        .child(crate::i18n::tr(crate::i18n::Key::K277)),
                );
            }
            StudioSheet::Result => {
                secondary = None;
                if reopen_token.is_some() {
                    primary = crate::i18n::tr(crate::i18n::Key::K278);
                    secondary = Some(crate::i18n::tr(crate::i18n::Key::K243));
                }
                let result = self.pages.history_result.clone().or_else(|| {
                    self.model.notice.as_ref().map(|n| match n {
                        Notice::Completed(c) => OperationOutcome::Completed(c.clone()),
                        Notice::Verified(v) => OperationOutcome::Verified(v.clone()),
                        Notice::AdditionalVerified { kind, verified } => {
                            OperationOutcome::AdditionalVerified {
                                kind: *kind,
                                verified: *verified,
                            }
                        }
                        Notice::AdditionalExtracted {
                            kind,
                            extracted,
                            entries,
                            warnings,
                        } => OperationOutcome::AdditionalExtracted {
                            kind: *kind,
                            extracted: extracted.clone(),
                            entries: *entries,
                            warnings: warnings.clone(),
                        },
                        Notice::AdditionalCreated { kind, completed } => {
                            OperationOutcome::AdditionalCreated {
                                kind: *kind,
                                completed: completed.clone(),
                            }
                        }
                        Notice::Error(e) => OperationOutcome::Failed(e.clone()),
                        Notice::Cancelled => OperationOutcome::Cancelled,
                    })
                });
                match result {
                    Some(OperationOutcome::Completed(c)) => {
                        heading = crate::i18n::tr(crate::i18n::Key::K279).into();
                        body = body
                            .child(studio_icon("check-circle", 38., p.success))
                            .child(note(c.output.to_string_lossy().into_owned(), p))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K280),
                                crate::i18n::num(c.entries as u64),
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K281),
                                format_size_ru(c.bytes),
                                p.text,
                                p,
                            ));
                        for warning in c.warnings {
                            body = body.child(note(crate::i18n::warning(&warning), p));
                        }
                    }
                    Some(OperationOutcome::Verified(v)) => {
                        heading = crate::i18n::tr(crate::i18n::Key::K089).into();
                        body = body
                            .child(studio_icon("check-circle", 38., p.success))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K282),
                                crate::i18n::num(v.files as u64),
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K283),
                                format_size_ru(v.bytes),
                                p.text,
                                p,
                            ))
                            .child(note(crate::i18n::tr(crate::i18n::Key::K053), p));
                    }
                    Some(OperationOutcome::AdditionalCreated { kind, completed }) => {
                        heading = crate::i18n::tr(crate::i18n::Key::K284).into();
                        body = body
                            .child(studio_icon("check-circle", 38., p.success))
                            .child(note(completed.output.to_string_lossy().into_owned(), p))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K144),
                                if matches!(
                                    kind,
                                    CreateKind::Rar5Store | CreateKind::Rar5Compressed
                                ) {
                                    crate::format_contract::create_label(kind).into()
                                } else {
                                    kind_label(creation_archive_kind(kind)).into()
                                },
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K280),
                                crate::i18n::num(completed.entries as u64),
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K281),
                                format_size_ru(completed.bytes),
                                p.text,
                                p,
                            ));
                        for warning in completed.warnings {
                            body = body.child(note(crate::i18n::warning(&warning), p));
                        }
                    }
                    Some(OperationOutcome::AdditionalExtracted {
                        kind,
                        extracted,
                        entries,
                        warnings,
                    }) => {
                        heading = crate::i18n::tr(crate::i18n::Key::K285).into();
                        body = body
                            .child(studio_icon("check-circle", 38., p.success))
                            .child(note(extracted.output.to_string_lossy().into_owned(), p))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K144),
                                kind_label(kind).into(),
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K280),
                                crate::i18n::num(entries as u64),
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K281),
                                format_size_ru(extracted.bytes),
                                p.text,
                                p,
                            ))
                            .child(note(integrity_label(extracted.integrity), p));
                        for warning in warnings {
                            body = body.child(note(crate::i18n::warning(&warning), p));
                        }
                    }
                    Some(OperationOutcome::AdditionalVerified { kind, verified }) => {
                        heading = crate::i18n::tr(crate::i18n::Key::K089).into();
                        body = body
                            .child(studio_icon("check-circle", 38., p.success))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K144),
                                kind_label(kind).into(),
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K282),
                                crate::i18n::num(verified.files as u64),
                                p.text,
                                p,
                            ))
                            .child(detail(
                                crate::i18n::tr(crate::i18n::Key::K283),
                                format_size_ru(verified.bytes),
                                p.text,
                                p,
                            ))
                            .child(note(integrity_label(verified.integrity), p));
                    }
                    Some(OperationOutcome::Failed(e)) => {
                        heading = crate::i18n::tr(crate::i18n::Key::K286).into();
                        body = body
                            .child(studio_icon("exclamation-circle", 38., p.error))
                            .child(note(e.presentation(), p));
                    }
                    Some(OperationOutcome::Cancelled) => {
                        heading = crate::i18n::tr(crate::i18n::Key::K090).into();
                        body = body.child(note(crate::i18n::tr(crate::i18n::Key::K287), p));
                    }
                    None => {
                        heading = crate::i18n::tr(crate::i18n::Key::K288).into();
                        body = body.child(note(crate::i18n::tr(crate::i18n::Key::K289), p));
                    }
                }
            }
        }
        let submit = cx.listener(move |v, _, w, cx| {
            if v.studio.sheet != Some(sheet) || v.dialog {
                return;
            }
            let current = v.studio.sheet.take();
            match current {
                Some(StudioSheet::Extract) => {
                    if let Some(mut request) = v.pages.extract_request.take() {
                        if v.studio_extract_request_matches(&request)
                            && !v.dialog
                            && !v.model.is_busy(JobClass::Write)
                        {
                            if let Request::Extract { preset, .. } = &mut request {
                                *preset = if v.studio_strict_only() {
                                    ExtractionPreset::SyncEachFile
                                } else {
                                    v.extraction_preset
                                };
                            }
                            v.start(request, cx);
                            if v.model.is_busy(JobClass::Write) {
                                v.studio_go(StudioPage::Operations, w, cx);
                            }
                        }
                    }
                }
                Some(StudioSheet::Verify) => {
                    if let Some(session) = v.pages.verify_target(v.model.session()).filter(|_| {
                        !v.probe && !v.model.is_opening() && !v.model.is_busy(JobClass::Write)
                    }) {
                        v.start(
                            Request::Verify {
                                session,
                                selection: Selection::All,
                            },
                            cx,
                        );
                        if v.model.is_busy(JobClass::Write) {
                            v.studio_go(StudioPage::Operations, w, cx);
                        }
                    }
                }
                Some(StudioSheet::Cancel) => {
                    if let Some(id) = v.pages.cancel_target(
                        v.model.job(JobClass::Write).map(|j| j.id),
                        v.model.pending_operations().iter().map(|j| j.id),
                    ) {
                        if v.model.job(JobClass::Write).is_some_and(|j| j.id == id) {
                            v.model.cancel(JobClass::Write);
                        } else {
                            v.model.cancel_queued(id);
                        }
                    }
                }
                Some(StudioSheet::Result) => {
                    if let Some(token) = reopen_token.filter(|_| v.pages.history_result.is_none()) {
                        match v.model.begin_reopen_source(token) {
                            Ok(job) => v.dispatch_job(job, cx),
                            Err(error) => v.error(error, cx),
                        }
                    } else if matches!(v.model.notice, Some(Notice::Error(_) | Notice::Cancelled)) {
                        v.model.notice = None;
                    }
                }
                _ => {}
            }
            v.pages.reset_context();
            cx.notify();
        });
        let width = (layout.content - 24.).clamp(280., 500.);
        Some(
            div()
                .id("studio-modal-scrim")
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba(0x00000044))
                .flex()
                .justify_center()
                .items_start()
                .pt(px(12.))
                .child(
                    div()
                        .id("studio-sheet")
                        .track_focus(&self.sheet_focus)
                        .tab_index(0)
                        .tab_stop(true)
                        .w(px(width))
                        .max_h(px((layout.height - 36.).max(180.)))
                        .overflow_y_scroll()
                        .rounded(px(16.))
                        .border_1()
                        .border_color(rgb(p.line))
                        .bg(rgb(p.paper))
                        .shadow_lg()
                        .p(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(title(heading, p))
                        .child(body)
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .children(secondary.map(|label| {
                                    studio_button(
                                        "studio-sheet-secondary",
                                        label,
                                        None,
                                        false,
                                        true,
                                        p,
                                        cx.listener(move |v, _, _, cx| {
                                            if v.studio.sheet != Some(sheet) || v.dialog {
                                                return;
                                            }
                                            v.studio.sheet = None;
                                            v.pages.reset_context();
                                            cx.notify();
                                        }),
                                    )
                                }))
                                .child(studio_button(
                                    "studio-sheet-primary",
                                    primary,
                                    None,
                                    true,
                                    enabled,
                                    p,
                                    submit,
                                )),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operation_titles_show_the_captured_subject_without_guessing() {
        assert_eq!(
            operation_title(OperationKind::Verify, Some("actual.zip")),
            "Verify archive · actual.zip"
        );
        assert_eq!(
            operation_title(OperationKind::Extract, None),
            "Extract archive"
        );
    }

    #[test]
    fn verify_uses_exact_captured_session_not_current_replacement() {
        let mut pages = StudioPagesState::default();
        assert_eq!(pages.verify_target(Some(7)), None);
        pages.capture_verify(7);
        assert_eq!(pages.verify_target(Some(7)), Some(7));
        assert_eq!(pages.verify_target(Some(8)), None);
        assert_eq!(pages.verify_target(None), None);
        pages.reset_context();
        assert_eq!(pages.verify_target(Some(7)), None);
    }
    #[test]
    fn cancel_uses_original_job_even_if_queue_advances() {
        let mut pages = StudioPagesState::default();
        assert_eq!(pages.cancel_target(Some(10), [11].into_iter()), None);
        pages.capture_cancel(11);
        assert_eq!(pages.cancel_target(Some(10), [11].into_iter()), Some(11));
        assert_eq!(pages.cancel_target(Some(11), std::iter::empty()), Some(11));
        assert_eq!(pages.cancel_target(Some(12), [13].into_iter()), None);
        assert_eq!(pages.cancel_target(None, std::iter::empty()), None);
        pages.capture_verify(9);
        assert_eq!(pages.cancel_target(Some(11), std::iter::empty()), None);
    }
}
