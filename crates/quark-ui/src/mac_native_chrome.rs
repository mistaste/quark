//! Native AppKit visual material and system raster icons for the real GPUI window.
//! GPUI remains the sole owner of click, keyboard, focus and operation state.
//! The glass siblings are behind its content view and cannot receive toolbar clicks.
use gpui::{Bounds, Pixels, RenderImage, Window, WindowBackgroundAppearance};
use objc2::rc::Retained;
use objc2::{runtime::AnyClass, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBitmapFormat, NSBitmapImageRep, NSBox, NSBoxType, NSColor, NSDeviceRGBColorSpace,
    NSGlassEffectView, NSGlassEffectViewStyle, NSGraphicsContext, NSImage,
    NSImageSymbolConfiguration, NSTitlePosition, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode,
    NSWorkspace,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::RefCell, collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct MacChrome {
    translucent: bool,
    glass: bool,
    backdrop: Option<Retained<NSBox>>,
    sidebar: Option<Retained<NSVisualEffectView>>,
    sidebar_active: bool,
    views: BTreeMap<&'static str, Retained<NSGlassEffectView>>,
}
impl MacChrome {
    pub(super) fn begin(
        &mut self,
        window: &Window,
        allowed: bool,
        groups: &[&str],
        toolbar: (f32, f32, f32, u32),
    ) {
        let allowed = allowed && MainThreadMarker::new().is_some() && native_view(window).is_some();
        if self.translucent != allowed {
            window.set_background_appearance(if allowed {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Opaque
            });
            self.translucent = allowed;
        }
        // SAFETY: same borrowed live NSView and main-thread restriction as show().
        let parent = native_view(window).and_then(|view| unsafe { view.superview() });
        self.sidebar_active =
            allowed && parent.is_some() && self.sidebar_material(window, toolbar.0);
        if !self.sidebar_active {
            if let Some(sidebar) = &self.sidebar {
                sidebar.setHidden(true);
            }
        }
        self.glass = allowed && parent.is_some() && AnyClass::get(c"NSGlassEffectView").is_some();
        // The content view's transparent pixels cannot serve as a reliable
        // color backdrop in window captures or against bright desktop content.
        // Put an actual AppKit underlay below the glass, matching the process's
        // automatically resolved system palette, not a global appearance change.
        self.glass = self.glass && self.toolbar_backdrop(window, toolbar);
        if !self.glass {
            if let Some(backdrop) = &self.backdrop {
                backdrop.setHidden(true);
            }
        }
        for (id, view) in &self.views {
            view.setHidden(!self.glass || !groups.contains(id));
        }
    }
    fn sidebar_material(&mut self, window: &Window, width: f32) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(view) = native_view(window) else {
            return false;
        };
        // SAFETY: live main-thread AppKit view borrowed from the GPUI window.
        let Some(parent) = (unsafe { view.superview() }) else {
            return false;
        };
        let b = view.bounds();
        if !(width.is_finite() && width > 0. && b.size.height.is_finite() && b.size.height > 0.) {
            return false;
        }
        let rect = view.convertRect_toView(
            NSRect::new(b.origin, NSSize::new(f64::from(width), b.size.height)),
            Some(&parent),
        );
        if !(rect.origin.x.is_finite()
            && rect.origin.y.is_finite()
            && rect.size.width.is_finite()
            && rect.size.height.is_finite()
            && rect.size.width > 0.
            && rect.size.height > 0.)
        {
            return false;
        }
        let sidebar = self.sidebar.get_or_insert_with(|| {
            let effect = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), rect);
            effect.setMaterial(NSVisualEffectMaterial::Sidebar);
            effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            effect.setState(NSVisualEffectState::FollowsWindowActiveState);
            effect
        });
        // SAFETY: retained sidebar belongs exclusively to this main-thread native window.
        let attached =
            unsafe { sidebar.superview() }.is_some_and(|current| std::ptr::eq(&*current, &*parent));
        if !attached {
            sidebar.removeFromSuperview();
            parent.addSubview_positioned_relativeTo(
                sidebar,
                NSWindowOrderingMode::Below,
                Some(view),
            );
        }
        if sidebar.frame() != rect {
            sidebar.setFrame(rect);
        }
        sidebar.setHidden(false);
        true
    }
    pub(super) fn sidebar_is_native(&self) -> bool {
        self.sidebar_active
    }
    fn toolbar_backdrop(&mut self, window: &Window, toolbar: (f32, f32, f32, u32)) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(view) = native_view(window) else {
            return false;
        };
        // SAFETY: same main-thread, borrowed live NSView contract as show().
        let Some(parent) = (unsafe { view.superview() }) else {
            return false;
        };
        let (x, width, height, ink) = toolbar;
        if !(x.is_finite() && width.is_finite() && height.is_finite() && width > 0. && height > 0.)
        {
            return false;
        }
        let y = if view.isFlipped() {
            0.
        } else {
            view.bounds().size.height - f64::from(height)
        };
        let rect = view.convertRect_toView(
            NSRect::new(
                NSPoint::new(f64::from(x), y),
                NSSize::new(f64::from(width), f64::from(height)),
            ),
            Some(&parent),
        );
        if !(rect.origin.x.is_finite()
            && rect.origin.y.is_finite()
            && rect.size.width.is_finite()
            && rect.size.height.is_finite()
            && rect.size.width > 0.
            && rect.size.height > 0.)
        {
            return false;
        }
        let backdrop = self.backdrop.get_or_insert_with(|| {
            let b = NSBox::initWithFrame(NSBox::alloc(mtm), rect);
            b.setBoxType(NSBoxType::Custom);
            b.setTitlePosition(NSTitlePosition::NoTitle);
            b.setBorderWidth(0.);
            b
        });
        let rgb = |shift| f64::from((ink >> shift) & 255) / 255.;
        backdrop.setFillColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
            rgb(16u32),
            rgb(8u32),
            rgb(0u32),
            1.,
        ));
        // SAFETY: the retained backdrop is owned by this main-thread window state.
        let attached = unsafe { backdrop.superview() }
            .is_some_and(|current| std::ptr::eq(&*current, &*parent));
        if !attached {
            backdrop.removeFromSuperview();
            // Any existing glass sibling must remain above this background.
            let prior = self.views.values().find(|g| {
                unsafe { g.superview() }.is_some_and(|current| std::ptr::eq(&*current, &*parent))
            });
            if let Some(g) = prior {
                parent.addSubview_positioned_relativeTo(
                    backdrop,
                    NSWindowOrderingMode::Below,
                    Some(g),
                );
            } else {
                parent.addSubview_positioned_relativeTo(
                    backdrop,
                    NSWindowOrderingMode::Below,
                    Some(view),
                );
            }
        }
        if backdrop.frame() != rect {
            backdrop.setFrame(rect);
        }
        backdrop.setHidden(false);
        true
    }
    pub(super) fn translucent(&self) -> bool {
        self.translucent
    }
    pub(super) fn glass(&self) -> bool {
        self.glass
    }
    pub(super) fn show(
        &mut self,
        id: &'static str,
        bounds: Bounds<Pixels>,
        window: &Window,
    ) -> bool {
        if let Some(view) = self.views.get(id) {
            // A failed frame must not retain a glass view at an obsolete position.
            view.setHidden(true);
        }
        if !self.glass {
            return false;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(view) = native_view(window) else {
            return false;
        };
        // SAFETY: the public raw-window handle borrows GPUI's live NSView for the
        // current frame; this call is on AppKit's main thread. The superview is
        // retained by the typed API and used only within this callback.
        let Some(parent) = (unsafe { view.superview() }) else {
            return false;
        };
        let x = f64::from(bounds.origin.x);
        let mut y = f64::from(bounds.origin.y);
        let w = f64::from(bounds.size.width);
        let h = f64::from(bounds.size.height);
        if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0. && h > 0.) {
            return false;
        }
        if !view.isFlipped() {
            y = view.bounds().size.height - y - h;
        }
        let rect = view.convertRect_toView(
            NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)),
            Some(&parent),
        );
        if !(rect.origin.x.is_finite()
            && rect.origin.y.is_finite()
            && rect.size.width.is_finite()
            && rect.size.height.is_finite()
            && rect.size.width > 0.
            && rect.size.height > 0.)
        {
            return false;
        }
        let glass = self.views.entry(id).or_insert_with(|| {
            // Class availability was checked in begin; no Tahoe-only API on older systems.
            let g = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), rect);
            g.setStyle(NSGlassEffectViewStyle::Regular);
            g
        });
        // SAFETY: retained glass is an AppKit main-thread object; compare its
        // actual current parent before repositioning after a hierarchy change.
        let attached =
            unsafe { glass.superview() }.is_some_and(|current| std::ptr::eq(&*current, &*parent));
        if !attached {
            glass.removeFromSuperview();
            parent.addSubview_positioned_relativeTo(glass, NSWindowOrderingMode::Below, Some(view));
        }
        glass.setCornerRadius(rect.size.height / 2.0);
        if glass.frame() != rect {
            glass.setFrame(rect);
        }
        glass.setHidden(false);
        true
    }
}
impl Drop for MacChrome {
    fn drop(&mut self) {
        // Desktop and native views are both main-thread objects.
        for view in self.views.values() {
            view.removeFromSuperview();
        }
        if let Some(backdrop) = &self.backdrop {
            backdrop.removeFromSuperview();
        }
        if let Some(sidebar) = &self.sidebar {
            sidebar.removeFromSuperview();
        }
    }
}
fn native_view(window: &Window) -> Option<&NSView> {
    MainThreadMarker::new()?;
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: GPUI documents this borrowed non-null AppKit handle as the
    // native NSView. The returned reference cannot outlive the Window borrow.
    Some(unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() })
}

thread_local! {
    // Bounded, process-local raster cache. No files or user content are read.
    static ICONS: RefCell<BTreeMap<(String,u32,u32),Arc<RenderImage>>> = const { RefCell::new(BTreeMap::new()) };
}
fn cached(
    key: (String, u32, u32),
    build: impl FnOnce() -> Option<Arc<RenderImage>>,
) -> Option<Arc<RenderImage>> {
    if let Some(icon) = ICONS.with(|c| c.borrow().get(&key).cloned()) {
        return Some(icon);
    }
    let icon = build()?;
    ICONS.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= 256 {
            c.clear();
        }
        c.insert(key, icon.clone());
    });
    Some(icon)
}
fn sf_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "archive" => "archivebox",
        "arrow-down-up" => "arrow.up.arrow.down",
        "box-arrow-down" => "square.and.arrow.down",
        "check-circle" => "checkmark.circle",
        "check-lg" => "checkmark",
        "check-square-fill" => "checkmark.square.fill",
        "chevron-down" => "chevron.down",
        "chevron-left" => "chevron.left",
        "chevron-right" => "chevron.right",
        "clock-history" => "clock.arrow.circlepath",
        "clock" => "clock",
        "dash" => "minus",
        "exclamation-circle" => "exclamationmark.circle",
        "eye" => "eye",
        "file-earmark-zip" => "doc.zipper",
        "file-earmark" => "doc",
        "folder-fill" => "folder.fill",
        "folder2-open" => "folder",
        "gear" => "gearshape",
        "grid" => "square.grid.2x2",
        "info-circle" => "info.circle",
        "layout-three-columns" => "rectangle.split.3x1",
        "lightning" => "bolt",
        "list-ul" => "list.bullet",
        "palette" => "paintpalette",
        "plus-circle" => "plus.circle",
        "plus" => "plus",
        "search" => "magnifyingglass",
        "sliders" => "slider.horizontal.3",
        "square" => "square",
        "trash" => "trash",
        "universal-access-circle" | "universal-access" => "accessibility",
        "x-circle" => "xmark.circle",
        "x-lg" => "xmark",
        "more" => "ellipsis",
        "arrange" => "rectangle.grid.2x2",
        "gallery" => "rectangle.bottomthird.inset.filled",
        _ => return None,
    })
}
pub(super) fn symbol(name: &str, size: f32, ink: u32) -> Option<Arc<RenderImage>> {
    MainThreadMarker::new()?;
    let name = sf_name(name)?;
    let size = size.round().clamp(8., 64.) as u32;
    let class = AnyClass::get(c"NSImageSymbolConfiguration")?;
    class.class_method(objc2::sel!(configurationWithPaletteColors:))?;
    cached((name.into(), size, ink), || {
        let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            None,
        )?;
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(
            f64::from((ink >> 16) & 255) / 255.,
            f64::from((ink >> 8) & 255) / 255.,
            f64::from(ink & 255) / 255.,
            1.,
        );
        let conf = NSImageSymbolConfiguration::configurationWithPaletteColors(
            &NSArray::from_retained_slice(&[color]),
        );
        let img = img.imageWithSymbolConfiguration(&conf)?;
        raster(&img, size)
    })
}
pub(super) fn file_icon(name: &str, folder: bool, size: f32) -> Option<Arc<RenderImage>> {
    MainThreadMarker::new()?;
    // Type-only lookup; no path, user file, decompressed content or thumbnail access.
    let ty = if folder {
        "public.folder".to_owned()
    } else {
        let ext = name.rsplit_once('.').map(|(_, e)| e).filter(|e| {
            !e.is_empty() && e.len() <= 12 && e.bytes().all(|c| c.is_ascii_alphanumeric())
        });
        ext.map_or_else(|| "public.data".to_owned(), |e| e.to_ascii_lowercase())
    };
    let size = size.round().clamp(8., 64.) as u32;
    cached((format!("type:{ty}"), size, 0), || {
        // Type-only API supports older macOS as well; no new UTI dependency.
        #[allow(deprecated)]
        let img = NSWorkspace::sharedWorkspace().iconForFileType(&NSString::from_str(&ty));
        raster(&img, size)
    })
}
fn raster(img: &NSImage, size: u32) -> Option<Arc<RenderImage>> {
    let n = (size * 2) as usize;
    let len = n.checked_mul(n)?.checked_mul(4)?;
    // SAFETY: null planes instruct AppKit to allocate a bounded owned bitmap;
    // all dimensions/format are explicit. We verify its row stride and non-null
    // storage before writing or reading; no pointers outlive the representation.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
        NSBitmapImageRep::alloc(),std::ptr::null_mut(),n as isize,n as isize,8,4,true,false,NSDeviceRGBColorSpace,NSBitmapFormat::empty(),(n*4) as isize,32)
    }?;
    if rep.bytesPerRow() != (n * 4) as isize
        || rep.samplesPerPixel() != 4
        || rep.pixelsWide() != n as isize
        || rep.pixelsHigh() != n as isize
        || rep.bitsPerPixel() != 32
        || rep.isPlanar()
    {
        return None;
    }
    let ptr = rep.bitmapData();
    if ptr.is_null() {
        return None;
    }
    unsafe { std::ptr::write_bytes(ptr, 0, len) };
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    let natural = img.size();
    let scale = (n as f64 / natural.width.max(1.)).min(n as f64 / natural.height.max(1.));
    let (w, h) = (natural.width * scale, natural.height * scale);
    img.drawInRect(NSRect::new(
        NSPoint::new((n as f64 - w) / 2., (n as f64 - h) / 2.),
        NSSize::new(w, h),
    ));
    NSGraphicsContext::restoreGraphicsState_class();
    let mut pixels = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
    // AppKit default is premultiplied RGBA, GPUI frame expects straight BGRA.
    for p in pixels.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
        p.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(n as u32, n as u32, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}
