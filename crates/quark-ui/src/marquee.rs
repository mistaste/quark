//! Pure archive-page marquee geometry. No GPUI, backend, preview or I/O calls.
use std::collections::BTreeSet;

pub const PAGE_LIMIT: usize = 256;
const DRAG_THRESHOLD_SQUARED: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

fn finite(point: [f32; 2]) -> bool {
    point.into_iter().all(f32::is_finite)
}

impl Rect {
    pub fn between(a: [f32; 2], b: [f32; 2]) -> Option<Self> {
        if !finite(a) || !finite(b) {
            return None;
        }
        Some(Self {
            left: a[0].min(b[0]),
            top: a[1].min(b[1]),
            right: a[0].max(b[0]),
            bottom: a[1].max(b[1]),
        })
    }

    pub fn valid(self) -> bool {
        finite([self.left, self.top])
            && finite([self.right, self.bottom])
            && self.left <= self.right
            && self.top <= self.bottom
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.valid()
            && other.valid()
            && self.left.max(other.left) < self.right.min(other.right)
            && self.top.max(other.top) < self.bottom.min(other.bottom)
    }

    pub fn contains(self, point: [f32; 2]) -> bool {
        self.valid()
            && self.left <= point[0]
            && point[0] < self.right
            && self.top <= point[1]
            && point[1] < self.bottom
    }
}

/// Map actual GPUI screen points into content coordinates. The scroll offset
/// is signed (negative while scrolling down); the anchor never moves.
pub fn content_point(screen: [f32; 2], origin: [f32; 2], offset: [f32; 2]) -> Option<[f32; 2]> {
    let point = [
        screen[0] - origin[0] - offset[0],
        screen[1] - origin[1] - offset[1],
    ];
    finite(point).then_some(point)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Replace,
    Add,
    Toggle,
}

/// The owner supplies an exact scope token for the accepted session, folder,
/// page offset, ordered row identities/support, and layout epoch. The scope
/// must be checked on every update and release; cancel cannot restore stale IDs.
#[derive(Clone, Debug)]
pub struct Marquee<T: Ord, Scope> {
    scope: Scope,
    baseline: BTreeSet<T>,
    start_screen: [f32; 2],
    anchor: [f32; 2],
    end: [f32; 2],
    active: bool,
    mode: Mode,
}

impl<T: Ord + Copy, Scope: Eq> Marquee<T, Scope> {
    /// Caller admits only primary-button down on empty *actual* canvas,
    /// with no modal or stale page. Unsupported tiles also block admission.
    pub fn begin(
        scope: Scope,
        baseline: BTreeSet<T>,
        screen: [f32; 2],
        content: [f32; 2],
        mode: Mode,
    ) -> Option<Self> {
        if baseline.len() > PAGE_LIMIT || !finite(screen) || !finite(content) {
            return None;
        }
        Some(Self {
            scope,
            baseline,
            start_screen: screen,
            anchor: content,
            end: content,
            active: false,
            mode,
        })
    }

    pub fn same_scope(&self, scope: &Scope) -> bool {
        &self.scope == scope
    }

    /// Physical pointer motion activates; scrolling alone cannot begin a drag.
    pub fn advance(&mut self, scope: &Scope, screen: [f32; 2], content: [f32; 2]) -> bool {
        if !self.same_scope(scope) || !finite(screen) || !finite(content) {
            return false;
        }
        if !self.active {
            let dx = screen[0] - self.start_screen[0];
            let dy = screen[1] - self.start_screen[1];
            self.active = dx * dx + dy * dy >= DRAG_THRESHOLD_SQUARED;
        }
        self.end = content;
        true
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn rect(&self) -> Option<Rect> {
        self.active
            .then(|| Rect::between(self.anchor, self.end))
            .flatten()
    }

    /// Item rectangles must be from the same actual layout. Caller supplies
    /// every supported current-page tile (including real offscreen tiles if
    /// scrolled across); never synthesize missing bounds or unseen pages.
    /// Each update derives from the initial snapshot, not the previous frame.
    pub fn selection(&self, scope: &Scope, items: &[(T, Rect)]) -> Option<BTreeSet<T>> {
        if !self.same_scope(scope)
            || items.len() > PAGE_LIMIT
            || items.iter().any(|(_, r)| !r.valid())
        {
            return None;
        }
        let unique: BTreeSet<_> = items.iter().map(|(id, _)| *id).collect();
        if unique.len() != items.len() || !self.baseline.is_subset(&unique) {
            return None;
        }
        let Some(rect) = self.rect() else {
            return Some(self.baseline.clone());
        };
        let hits: BTreeSet<_> = items
            .iter()
            .filter(|(_, r)| rect.overlaps(*r))
            .map(|(id, _)| *id)
            .collect();
        Some(match self.mode {
            Mode::Replace => hits,
            Mode::Add => self.baseline.union(&hits).copied().collect(),
            Mode::Toggle => self.baseline.symmetric_difference(&hits).copied().collect(),
        })
    }

    /// Escape / focus loss only restore the same page. A changed scope must
    /// discard the gesture without touching the new model selection.
    pub fn cancel(self, scope: &Scope) -> Option<BTreeSet<T>> {
        self.same_scope(scope).then_some(self.baseline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(a: [f32; 2], b: [f32; 2]) -> Rect {
        Rect::between(a, b).unwrap()
    }
    fn set(ids: &[u8]) -> BTreeSet<u8> {
        ids.iter().copied().collect()
    }
    #[test]
    fn overlap_is_positive_area_and_reverse_drag() {
        let a = rect([10., 10.], [0., 0.]);
        assert!(a.overlaps(rect([9., 9.], [20., 20.])));
        assert!(!a.overlaps(rect([10., 0.], [20., 10.])));
        assert!(!a.overlaps(rect([5., 5.], [5., 9.])));
        assert!(a.contains([0., 0.]));
        assert!(!a.contains([10., 10.]));
    }
    #[test]
    fn threshold_and_scrolled_anchor() {
        let mut drag =
            Marquee::begin(1, set(&[1]), [100., 100.], [20., 20.], Mode::Replace).unwrap();
        assert!(drag.advance(&1, [103., 100.], [23., 500.]));
        assert!(!drag.active());
        assert!(drag.advance(&1, [104., 100.], [24., 500.]));
        assert_eq!(drag.rect(), Some(rect([20., 20.], [24., 500.])));
        assert_eq!(
            content_point([40., 50.], [10., 20.], [0., -100.]),
            Some([30., 130.])
        );
    }
    #[test]
    fn selection_is_stable_from_initial_snapshot() {
        let items = [
            (1, rect([0., 0.], [10., 10.])),
            (2, rect([20., 20.], [30., 30.])),
            (3, rect([40., 40.], [50., 50.])),
        ];
        for (mode, expected) in [
            (Mode::Replace, set(&[1, 2])),
            (Mode::Add, set(&[1, 2, 3])),
            (Mode::Toggle, set(&[2, 3])),
        ] {
            let mut drag = Marquee::begin(7, set(&[1, 3]), [-5., -5.], [-5., -5.], mode).unwrap();
            drag.advance(&7, [35., 35.], [35., 35.]);
            assert_eq!(drag.selection(&7, &items), Some(expected.clone()));
            assert_eq!(drag.selection(&7, &items), Some(expected));
            drag.advance(&7, [-1., -1.], [-1., -1.]);
            assert_eq!(
                drag.selection(&7, &items),
                Some(if mode == Mode::Replace {
                    set(&[])
                } else {
                    set(&[1, 3])
                })
            );
            assert_eq!(drag.cancel(&7), Some(set(&[1, 3])));
        }
    }
    #[test]
    fn stable_ids_distinguish_folder_and_entry_and_reject_stale_or_partial_page() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        enum Id {
            Folder(u8),
            Entry(u8),
        }
        let items = [
            (Id::Folder(7), rect([0., 0.], [10., 10.])),
            (Id::Entry(7), rect([20., 20.], [30., 30.])),
        ];
        let mut drag = Marquee::begin(
            (1, 0),
            BTreeSet::from([Id::Folder(7)]),
            [-5., -5.],
            [-5., -5.],
            Mode::Toggle,
        )
        .unwrap();
        assert!(drag.advance(&(1, 0), [35., 35.], [35., 35.]));
        assert_eq!(
            drag.selection(&(1, 0), &items),
            Some(BTreeSet::from([Id::Entry(7)]))
        );
        assert!(drag.selection(&(1, 1), &items).is_none());
        assert!(drag.selection(&(1, 0), &items[1..]).is_none());
        assert!(!drag.advance(&(1, 1), [0., 0.], [0., 0.]));
        assert!(drag.cancel(&(1, 1)).is_none());
    }
}
