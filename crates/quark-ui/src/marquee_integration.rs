//! Pointer-only selection in the real bounded archive grid.
use super::*;
use crate::model::PAGE_LIMIT;
use gpui::{AnyElement, DispatchPhase, MouseMoveEvent, MouseUpEvent, ScrollWheelEvent};
use marquee::{Marquee, Mode, Rect};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Scope {
    session: SessionId,
    location: Location,
    offset: usize,
    total: usize,
    rows: Vec<(RowTarget, bool)>,
    viewport: [u32; 4],
    layout: [u32; 2],
}

pub(super) struct MarqueeGesture {
    model: Marquee<RowTarget, Scope>,
    pointer: [f32; 2],
    mode: Mode,
}

struct Geometry {
    scope: Scope,
    viewport: Rect,
    offset: [f32; 2],
    all: Vec<(RowTarget, bool, Rect)>,
}

fn position(p: Point<Pixels>) -> [f32; 2] {
    [p.x.into(), p.y.into()]
}

fn rect(b: Bounds<Pixels>) -> Option<Rect> {
    Rect::between(position(b.origin), position(b.bottom_right()))
        .filter(|r| r.left < r.right && r.top < r.bottom)
}

fn focus_actual_tile(viewport: &ScrollHandle, layout: &ScrollHandle, index: usize) -> bool {
    let Some(tile) = layout.bounds_for_item(index) else {
        return false;
    };
    let bounds = viewport.bounds();
    let offset = viewport.offset();
    let max = viewport.max_offset().height;
    if bounds.size.height <= px(0.) || tile.size.height <= px(0.) {
        return false;
    }
    let inner_top = layout.bounds().top();
    let top = tile.top() - inner_top + bounds.top() + offset.y;
    let bottom = tile.bottom() - inner_top + bounds.top() + offset.y;
    let next = if top < bounds.top() {
        offset.y + bounds.top() - top
    } else if bottom > bounds.bottom() {
        offset.y + bounds.bottom() - bottom
    } else {
        offset.y
    };
    let next = next.max(-max).min(px(0.));
    if next != offset.y {
        viewport.set_offset(point(offset.x, next));
    }
    true
}

impl Desktop {
    pub(super) fn request_grid_focus_scroll(&self, index: usize) {
        if !focus_actual_tile(&self.grid_scroll, &self.grid_layout, index) {
            self.grid_scroll_pending.set(Some(index));
        }
    }
    fn marquee_geometry(&self) -> Option<Geometry> {
        if self.probe
            || self.dialog
            || self.studio.sheet.is_some()
            || self.studio.page != studio_shell::StudioPage::Archive
            || self.studio.view != studio_shell::StudioView::Grid
            || self.model.is_busy(JobClass::Browse)
            || self.model.is_busy(JobClass::Write)
        {
            return None;
        }
        let page = self.model.page.as_ref()?;
        if page.rows.len() > PAGE_LIMIT {
            return None;
        }
        let viewport = rect(self.grid_scroll.bounds())?;
        // Inner child bounds already include the painted outer offset.
        // Normalize using their same-frame parent, not the live offset,
        // which can be changed by autoscroll before the next frame.
        let inner = rect(self.grid_layout.bounds())?;
        let origin = [inner.left, inner.top];
        // Every actual laid-out row must be present. No synthetic tile pitch,
        // unloaded rows, or unsupported-entry targets are ever selected.
        if self.grid_layout.bounds_for_item(page.rows.len()).is_some() {
            return None;
        }
        let mut all = Vec::with_capacity(page.rows.len());
        for (i, row) in page.rows.iter().enumerate() {
            let bounds = rect(self.grid_layout.bounds_for_item(i)?)?;
            let local = Rect::between(
                [bounds.left - origin[0], bounds.top - origin[1]],
                [bounds.right - origin[0], bounds.bottom - origin[1]],
            )?;
            all.push((row.target, row.supported, local));
        }
        Some(Geometry {
            scope: Scope {
                session: page.session,
                location: page.location.clone(),
                offset: page.offset,
                total: page.total,
                rows: page.rows.iter().map(|r| (r.target, r.supported)).collect(),
                viewport: [
                    viewport.left.to_bits(),
                    viewport.top.to_bits(),
                    viewport.right.to_bits(),
                    viewport.bottom.to_bits(),
                ],
                layout: self.marquee_layout,
            },
            viewport,
            offset: position(self.grid_scroll.offset()),
            all,
        })
    }

    pub(super) fn marquee_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_marquee(cx);
        let Some(geometry) = self.marquee_geometry() else {
            return;
        };
        let pointer = position(event.position);
        if !geometry.viewport.contains(pointer) {
            return;
        }
        let Some(local) = marquee::content_point(
            pointer,
            [geometry.viewport.left, geometry.viewport.top],
            geometry.offset,
        ) else {
            return;
        };
        // Even an unsupported file tile is not blank canvas.
        if geometry
            .all
            .iter()
            .any(|(_, _, bounds)| bounds.contains(local))
        {
            return;
        }
        let modifier = event.modifiers;
        let mode = if (cfg!(target_os = "macos") && modifier.platform)
            || (!cfg!(target_os = "macos") && modifier.control)
        {
            Mode::Toggle
        } else if modifier.shift {
            Mode::Add
        } else {
            Mode::Replace
        };
        let Some(model) = Marquee::begin(
            geometry.scope,
            self.model.selected.clone(),
            pointer,
            local,
            mode,
        ) else {
            return;
        };
        self.marquee_epoch = self.marquee_epoch.wrapping_add(1);
        let epoch = self.marquee_epoch;
        self.marquee = Some(MarqueeGesture {
            model,
            pointer,
            mode,
        });
        self.studio.grid_keyboard_focus = false;
        window.focus(&self.browser_focus);
        // One bounded timer exists only while this exact gesture is held.
        let timer = cx.background_executor().clone();
        cx.spawn(async move |this, cx| loop {
            timer.timer(Duration::from_millis(16)).await;
            if !this
                .update(cx, |view, cx| view.marquee_autoscroll(epoch, cx))
                .unwrap_or(false)
            {
                break;
            }
        })
        .detach();
        cx.stop_propagation();
        cx.notify();
    }

    fn apply_marquee_selection(&mut self, selected: BTreeSet<RowTarget>, cx: &mut Context<Self>) {
        if self.model.replace_page_selection(selected) {
            self.render_image = None;
            self.preview_lines.clear();
            self.studio.cancel_column();
            self.studio.selection_serial = self.studio.selection_serial.wrapping_add(1);
            cx.notify();
        }
    }

    fn update_marquee(&mut self, pointer: [f32; 2], cx: &mut Context<Self>) -> bool {
        let Some(geometry) = self.marquee_geometry() else {
            self.cancel_marquee(cx);
            return false;
        };
        let clamped = [
            pointer[0].clamp(geometry.viewport.left, geometry.viewport.right),
            pointer[1].clamp(geometry.viewport.top, geometry.viewport.bottom),
        ];
        let Some(local) = marquee::content_point(
            clamped,
            [geometry.viewport.left, geometry.viewport.top],
            geometry.offset,
        ) else {
            self.cancel_marquee(cx);
            return false;
        };
        let items: Vec<_> = geometry
            .all
            .iter()
            .filter(|(_, supported, _)| *supported)
            .map(|(target, _, r)| (*target, *r))
            .collect();
        let Some(gesture) = self.marquee.as_mut() else {
            return false;
        };
        if !gesture.model.advance(&geometry.scope, pointer, local) {
            self.cancel_marquee(cx);
            return false;
        }
        gesture.pointer = pointer;
        let Some(selected) = gesture.model.selection(&geometry.scope, &items) else {
            self.cancel_marquee(cx);
            return false;
        };
        if gesture.model.active() {
            self.apply_marquee_selection(selected, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn marquee_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marquee.is_none() {
            return;
        }
        if !event.dragging() {
            self.cancel_marquee(cx);
            return;
        }
        self.update_marquee(position(event.position), cx);
        cx.stop_propagation();
    }

    fn marquee_autoscroll(&mut self, epoch: u64, cx: &mut Context<Self>) -> bool {
        if self.marquee_epoch != epoch {
            return false;
        }
        let Some(gesture) = self.marquee.as_ref() else {
            return false;
        };
        let pointer = gesture.pointer;
        let active = gesture.model.active();
        let Some(geometry) = self.marquee_geometry() else {
            self.cancel_marquee(cx);
            return false;
        };
        if !gesture.model.same_scope(&geometry.scope) {
            self.cancel_marquee(cx);
            return false;
        }
        if !active {
            return true;
        }
        let dy = if pointer[1] <= geometry.viewport.top + 24. {
            12.
        } else if pointer[1] >= geometry.viewport.bottom - 24. {
            -12.
        } else {
            0.
        };
        let previous = self.grid_scroll.offset();
        let max: f32 = self.grid_scroll.max_offset().height.into();
        let old: f32 = previous.y.into();
        let next = (old + dy).clamp(-max.max(0.), 0.);
        if (next - old).abs() > 0.01 {
            self.grid_scroll.set_offset(point(previous.x, px(next)));
            return self.update_marquee(pointer, cx);
        }
        true
    }

    pub(super) fn marquee_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marquee.is_none() {
            return;
        }
        if !self.update_marquee(position(event.position), cx) {
            return;
        }
        let Some(gesture) = self.marquee.take() else {
            return;
        };
        self.marquee_epoch = self.marquee_epoch.wrapping_add(1);
        if !gesture.model.active() && gesture.mode == Mode::Replace {
            self.apply_marquee_selection(BTreeSet::new(), cx);
        }
        if let Some(page) = self.model.page.as_ref() {
            if let Some(index) = page
                .rows
                .iter()
                .position(|row| self.model.selected.contains(&row.target))
            {
                self.cursor = index;
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn cancel_marquee(&mut self, cx: &mut Context<Self>) {
        let Some(gesture) = self.marquee.take() else {
            return;
        };
        self.marquee_epoch = self.marquee_epoch.wrapping_add(1);
        if let Some(geometry) = self.marquee_geometry() {
            if let Some(baseline) = gesture.model.cancel(&geometry.scope) {
                self.apply_marquee_selection(baseline, cx);
            }
        }
        cx.notify();
    }

    fn grid_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.studio.page != studio_shell::StudioPage::Archive
            || self.studio.view != studio_shell::StudioView::Grid
            || self.dialog
            || self.studio.sheet.is_some()
            || !window.is_window_active()
        {
            return;
        }
        let Some(viewport) = rect(self.grid_scroll.bounds()) else {
            return;
        };
        if !viewport.contains(position(event.position)) {
            return;
        }
        let movement = event.delta.pixel_delta(window.line_height());
        let delta = if movement.y != px(0.) {
            movement.y
        } else {
            movement.x
        };
        let old = self.grid_scroll.offset();
        let max = self.grid_scroll.max_offset().height;
        let next = (old.y + delta).clamp(-max.max(px(0.)), px(0.));
        if delta != px(0.) && max > px(0.) {
            self.grid_scroll.set_offset(point(old.x, next));
            if let Some(pointer) = self.marquee.as_ref().map(|g| g.pointer) {
                self.update_marquee(pointer, cx);
            } else if next != old.y {
                cx.notify();
            }
            cx.stop_propagation();
        }
    }

    pub(super) fn marquee_overlay(&self, p: StudioPalette, cx: &Context<Self>) -> AnyElement {
        let active = self.marquee.as_ref().and_then(|g| g.model.rect());
        let scroll = self.grid_scroll.clone();
        let layout = self.grid_layout.clone();
        let pending = self.grid_scroll_pending.clone();
        let weak = cx.weak_entity();
        canvas(
            move |_, window, _| {
                if let Some(index) = pending.get() {
                    if focus_actual_tile(&scroll, &layout, index) {
                        pending.set(None);
                        window.refresh();
                    }
                }
                let region = active?;
                let view = rect(scroll.bounds())?;
                let offset = position(scroll.offset());
                let l = (region.left + view.left + offset[0]).max(view.left);
                let t = (region.top + view.top + offset[1]).max(view.top);
                let r = (region.right + view.left + offset[0]).min(view.right);
                let b = (region.bottom + view.top + offset[1]).min(view.bottom);
                (l < r && t < b)
                    .then(|| Bounds::new(point(px(l), px(t)), size(px(r - l), px(b - t))))
            },
            move |_, area, window, _| {
                let wheel = weak.clone();
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, app| {
                    if phase == DispatchPhase::Capture {
                        let _ = wheel.update(app, |view, cx| view.grid_wheel(event, window, cx));
                    }
                });
                let down = weak.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, app| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = down.update(app, |view, cx| view.marquee_down(event, window, cx));
                    }
                });
                let move_view = weak.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, app| {
                    if phase == DispatchPhase::Capture {
                        let _ =
                            move_view.update(app, |view, cx| view.marquee_move(event, window, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = weak.update(app, |view, cx| {
                            if view.marquee.is_some() {
                                if rect(view.grid_scroll.bounds())
                                    .is_some_and(|r| r.contains(position(event.position)))
                                {
                                    view.marquee_up(event, window, cx);
                                } else {
                                    view.cancel_marquee(cx);
                                }
                            }
                        });
                    }
                });
                if let Some(bounds) = area {
                    window.paint_quad(gpui::quad(
                        bounds,
                        px(0.),
                        gpui::rgba((p.row_selected << 8) | 0x28),
                        px(1.),
                        gpui::rgba((p.row_selected << 8) | 0xd0),
                        gpui::BorderStyle::default(),
                    ));
                }
            },
        )
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full()
        .into_any_element()
    }
}
