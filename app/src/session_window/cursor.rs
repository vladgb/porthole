//! The PC's pointer shapes as GTK cursors.
//!
//! Shapes arrive in remote desktop pixels, which are device pixels here, while GTK measures
//! cursors in logical pixels: on a scaled display a shape must be shown smaller than its bitmap.

use std::sync::LazyLock;

use gtk4::prelude::*;
use gtk4::{gdk, gdk_pixbuf, glib};
use porthole_core::DecodedPointer;

/// Hyprland (as of 0.57) shows cursor bitmaps at one logical pixel per pixel, ignoring the size GTK
/// asks for (`wp_viewport`), and keeps the old hotspot when only the shape changes
/// (`wl_surface.offset`).
static HYPRLAND: LazyLock<bool> = LazyLock::new(|| std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some());

/// Where a shape goes, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    width: i32,
    height: i32,
    hotspot_x: i32,
    hotspot_y: i32,
}

impl Placement {
    fn new(size: (u16, u16), hotspot: (u16, u16), scale: f64) -> Self {
        let logical = |v: u16| (f64::from(v) / scale).round() as i32;
        let (width, height) = (logical(size.0).max(1), logical(size.1).max(1));
        Self {
            width,
            height,
            hotspot_x: logical(hotspot.0).min(width - 1),
            hotspot_y: logical(hotspot.1).min(height - 1),
        }
    }
}

/// A cursor for `pointer` on a display with this scale; `None` if the bitmap is malformed.
pub(super) fn from_pointer(pointer: &DecodedPointer, scale: f64) -> Option<gdk::Cursor> {
    let (w, h) = (usize::from(pointer.width), usize::from(pointer.height));
    if w == 0 || h == 0 {
        return None;
    }
    let bytes = glib::Bytes::from(pointer.bitmap_data.get(..w * h * 4)?);
    let (width, height) = (i32::from(pointer.width), i32::from(pointer.height));
    let place = Placement::new(
        (pointer.width, pointer.height),
        (pointer.hotspot_x, pointer.hotspot_y),
        scale,
    );

    if *HYPRLAND && (place.width, place.height) != (width, height) {
        let pixbuf =
            gdk_pixbuf::Pixbuf::from_bytes(&bytes, gdk_pixbuf::Colorspace::Rgb, true, 8, width, height, width * 4)
                .scale_simple(place.width, place.height, gdk_pixbuf::InterpType::Bilinear)?;
        let texture = gdk::MemoryTexture::new(
            place.width,
            place.height,
            gdk::MemoryFormat::R8g8b8a8,
            &pixbuf.read_pixel_bytes(),
            usize::try_from(pixbuf.rowstride()).ok()?,
        );
        return Some(gdk::Cursor::from_texture(
            &texture,
            place.hotspot_x,
            place.hotspot_y,
            None,
        ));
    }

    // The full bitmap with its logical size, so it stays sharp.
    let texture = gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::R8g8b8a8, &bytes, w * 4);
    gdk::Cursor::from_callback(
        move |_, _, _, width, height, hotspot_x, hotspot_y| {
            *width = place.width;
            *height = place.height;
            *hotspot_x = place.hotspot_x;
            *hotspot_y = place.hotspot_y;
            texture.clone().upcast()
        },
        None,
    )
}

/// Shows `cursor` over `widget`.
pub(super) fn apply(widget: &impl IsA<gtk4::Widget>, cursor: Option<&gdk::Cursor>) {
    // Going through a named cursor makes GTK send the new hotspot in a way Hyprland obeys.
    if *HYPRLAND && cursor.is_some_and(|c| c.name().is_none()) {
        widget.set_cursor_from_name(Some("default"));
    }
    widget.set_cursor(cursor);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(width: i32, height: i32, hotspot_x: i32, hotspot_y: i32) -> Placement {
        Placement {
            width,
            height,
            hotspot_x,
            hotspot_y,
        }
    }

    #[test]
    fn shapes_shrink_with_the_display_scale() {
        assert_eq!(Placement::new((32, 32), (5, 7), 1.0), placement(32, 32, 5, 7));
        assert_eq!(Placement::new((48, 48), (24, 24), 1.6), placement(30, 30, 15, 15));
        assert_eq!(Placement::new((64, 32), (0, 31), 2.0), placement(32, 16, 0, 15));
    }

    #[test]
    fn hotspots_stay_inside_the_shape() {
        assert_eq!(Placement::new((32, 32), (31, 40), 2.0), placement(16, 16, 15, 15));
        assert_eq!(Placement::new((1, 1), (0, 0), 4.0), placement(1, 1, 0, 0));
    }
}
