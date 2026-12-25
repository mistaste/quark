//! Exact Bootstrap Icons v1.13.2 native asset subset for Studio Golden Gate.
//!
//! The approved HTML's font matched this release byte-for-byte. The assets
//! are the official unchanged SVGs, embedded into the desktop executable
//! at compile time. GPUI renders a device-scale monochrome SVG mask; callers
//! set the current palette foreground/accent through Styled::text_color.
//! For example: svg().path("studio/search.svg").size(px(18.)).text_color(rgb(accent)).
//! There is no browser, downloaded font, or arbitrary filesystem lookup.

use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

macro_rules! studio_asset {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../assets/studio/", $name)) as &[u8],
        )
    };
}

const ASSETS: &[(&str, &[u8])] = &[
    studio_asset!("archive.svg"),
    studio_asset!("arrow-down-up.svg"),
    studio_asset!("box-arrow-down.svg"),
    studio_asset!("check-circle.svg"),
    studio_asset!("check-lg.svg"),
    studio_asset!("check-square-fill.svg"),
    studio_asset!("chevron-down.svg"),
    studio_asset!("chevron-left.svg"),
    studio_asset!("chevron-right.svg"),
    studio_asset!("clock-history.svg"),
    studio_asset!("clock.svg"),
    studio_asset!("dash.svg"),
    studio_asset!("exclamation-circle.svg"),
    studio_asset!("eye.svg"),
    studio_asset!("file-earmark-zip.svg"),
    studio_asset!("file-earmark.svg"),
    studio_asset!("folder-fill.svg"),
    studio_asset!("folder2-open.svg"),
    studio_asset!("gear.svg"),
    studio_asset!("grid.svg"),
    studio_asset!("info-circle.svg"),
    studio_asset!("layout-three-columns.svg"),
    studio_asset!("lightning.svg"),
    studio_asset!("list-ul.svg"),
    studio_asset!("palette.svg"),
    studio_asset!("plus-circle.svg"),
    studio_asset!("plus.svg"),
    studio_asset!("search.svg"),
    studio_asset!("sliders.svg"),
    studio_asset!("square.svg"),
    studio_asset!("trash.svg"),
    studio_asset!("universal-access-circle.svg"),
    studio_asset!("universal-access.svg"),
    studio_asset!("x-circle.svg"),
    studio_asset!("x-lg.svg"),
];

/// The native application's fixed embedded Studio icon provider.
pub(super) struct StudioIcons;

impl AssetSource for StudioIcons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let Some(name) = path.strip_prefix("studio/") else {
            return Ok(None);
        };
        Ok(ASSETS
            .iter()
            .find(|(file, _)| *file == name)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        match path {
            "" => Ok(vec!["studio".into()]),
            "studio" | "studio/" => Ok(ASSETS
                .iter()
                .map(|(name, _)| SharedString::from(*name))
                .collect()),
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_studio_icons_are_embedded_static_svg_assets() {
        let source = StudioIcons;
        let entries = source.list("studio").unwrap();
        assert_eq!(entries.len(), 35);
        assert_eq!(source.list("studio/").unwrap(), entries);
        for name in entries {
            let path = format!("studio/{name}");
            let bytes = source.load(&path).unwrap().expect("listed asset");
            assert!(matches!(bytes, Cow::Borrowed(_)));
            let svg = std::str::from_utf8(bytes.as_ref()).unwrap();
            assert!(svg.contains("viewBox=\"0 0 16 16\""));
            assert!(svg.contains("fill=\"currentColor\""));
            assert!(svg.contains("<path") || svg.contains("<circle"));
            assert!(!svg.contains("<script") && !svg.contains("href="));
        }
    }

    #[test]
    fn missing_or_non_asset_paths_do_not_access_the_filesystem() {
        let source = StudioIcons;
        for path in [
            "../LICENSE",
            "studio/../LICENSE",
            "studio/nested/plus.svg",
            "studio/not-an-icon.svg",
            "studio/LICENSE",
            "studio/SOURCE.json",
            "/studio/plus.svg",
            "plus.svg",
        ] {
            assert!(source.load(path).unwrap().is_none());
        }
        assert!(source.list("studio/../").unwrap().is_empty());
    }
}
