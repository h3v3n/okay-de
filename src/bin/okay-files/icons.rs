//! Vector icons for okay-files (Finder-style folders/documents and line glyphs).

use crate::canvas::{Canvas, Rgba};
use crate::fsops::FileKind;

/// Folder tint, slightly bluer than the DE accent so folders read as folders.
const FOLDER_TOP: Rgba = Rgba::rgb(120, 182, 245);
const FOLDER_BOTTOM: Rgba = Rgba::rgb(82, 150, 228);
const FOLDER_BACK: Rgba = Rgba::rgb(70, 132, 210);

/// Large folder icon in a `size`×`size` box.
pub fn folder(c: &mut Canvas, x: f32, y: f32, size: f32, emblem: Option<SideGlyph>) {
    let w = size * 0.92;
    let h = size * 0.70;
    let fx = x + (size - w) * 0.5;
    let fy = y + size * 0.18;
    let r = size * 0.07;
    // Back plate with tab.
    c.fill_rrect(fx, fy - size * 0.06, w * 0.42, size * 0.16, r, FOLDER_BACK);
    c.fill_rrect(fx, fy, w, h, r, FOLDER_BACK);
    // Front plate.
    let front_y = fy + size * 0.10;
    c.fill_rrect_vgrad(
        fx,
        front_y,
        w,
        h - size * 0.10,
        r,
        FOLDER_TOP,
        FOLDER_BOTTOM,
    );
    c.hline(
        fx + r,
        front_y + 0.5,
        w - 2.0 * r,
        Rgba::new(255, 255, 255, 0.35),
    );
    if let Some(g) = emblem {
        let gs = size * 0.30;
        side_glyph(
            c,
            fx + (w - gs) * 0.5,
            front_y + (h - size * 0.10 - gs) * 0.5,
            gs,
            g,
            Rgba::new(40, 90, 160, 0.75),
        );
    }
}

fn kind_badge(kind: FileKind) -> Option<(&'static str, Rgba)> {
    Some(match kind {
        FileKind::Pdf => ("PDF", Rgba::rgb(232, 76, 61)),
        FileKind::Image => ("IMG", Rgba::rgb(64, 186, 120)),
        FileKind::Audio => ("AUDIO", Rgba::rgb(236, 92, 140)),
        FileKind::Video => ("VIDEO", Rgba::rgb(150, 100, 230)),
        FileKind::Archive => ("ZIP", Rgba::rgb(190, 140, 80)),
        FileKind::Code => ("CODE", Rgba::rgb(90, 130, 200)),
        FileKind::Document => ("DOC", Rgba::rgb(60, 120, 220)),
        FileKind::Spreadsheet => ("XLS", Rgba::rgb(46, 160, 90)),
        FileKind::Presentation => ("PPT", Rgba::rgb(230, 120, 50)),
        FileKind::DiskImage => ("DISK", Rgba::rgb(120, 125, 140)),
        FileKind::Executable => ("EXEC", Rgba::rgb(70, 75, 90)),
        FileKind::Text => return None,
        FileKind::Folder | FileKind::Other => return None,
    })
}

/// Document page with a folded corner and a coloured kind badge.
pub fn document(c: &mut Canvas, x: f32, y: f32, size: f32, kind: FileKind) {
    let w = size * 0.66;
    let h = size * 0.86;
    let px = x + (size - w) * 0.5;
    let py = y + (size - h) * 0.5;
    let fold = size * 0.20;
    let r = size * 0.05;
    c.shadow(
        px,
        py + size * 0.02,
        w,
        h,
        r,
        size * 0.05,
        Rgba::new(0, 0, 0, 0.22),
    );
    let paper = Rgba::rgb(250, 250, 252);
    // Page body without the folded corner: union of two rects + the fold triangle.
    c.fill_rrect(px, py + fold, w, h - fold, r, paper);
    c.fill_rrect(px, py, w - fold, fold + r * 2.0, r, paper);
    c.fill_convex(
        &[
            (px + w - fold, py),
            (px + w, py + fold),
            (px + w - fold, py + fold),
        ],
        Rgba::rgb(214, 216, 224),
    );

    if kind == FileKind::Image {
        // Landscape thumbnail glyph.
        let ix = px + w * 0.16;
        let iy = py + h * 0.38;
        let iw = w * 0.68;
        let ih = h * 0.36;
        c.fill_rrect(ix, iy, iw, ih, size * 0.03, Rgba::rgb(170, 214, 245));
        c.fill_convex(
            &[
                (ix + iw * 0.05, iy + ih),
                (ix + iw * 0.38, iy + ih * 0.35),
                (ix + iw * 0.70, iy + ih),
            ],
            Rgba::rgb(64, 160, 100),
        );
        c.fill_convex(
            &[
                (ix + iw * 0.45, iy + ih),
                (ix + iw * 0.70, iy + ih * 0.55),
                (ix + iw * 0.95, iy + ih),
            ],
            Rgba::rgb(46, 130, 84),
        );
        c.fill_circle(
            ix + iw * 0.78,
            iy + ih * 0.28,
            ih * 0.13,
            Rgba::rgb(255, 214, 90),
        );
        return;
    }

    // Faux text lines.
    let lines = if kind_badge(kind).is_some() { 3 } else { 6 };
    let line_c = Rgba::new(150, 155, 170, 0.55);
    for i in 0..lines {
        let ly = py + fold + size * 0.06 + i as f32 * size * 0.075;
        let lw = if i % 3 == 2 { w * 0.45 } else { w * 0.70 };
        c.fill_rrect(px + w * 0.15, ly, lw, size * 0.03, size * 0.015, line_c);
    }
    if let Some((label, color)) = kind_badge(kind) {
        let bh = size * 0.17;
        let by = py + h - bh - size * 0.08;
        let font = (size * 0.12).max(6.5);
        let tw = c.text_width(label, font, true);
        let bw = (tw + size * 0.12).min(w * 0.92);
        let bx = px + (w - bw) * 0.5;
        c.fill_rrect(bx, by, bw, bh, size * 0.035, color);
        if size >= 32.0 {
            c.text_center(
                bx + bw * 0.5,
                by + bh * 0.5,
                label,
                font,
                true,
                Rgba::rgb(255, 255, 255),
            );
        }
    }
}

pub fn file_icon(c: &mut Canvas, x: f32, y: f32, size: f32, kind: FileKind) {
    if kind == FileKind::Folder {
        folder(c, x, y, size, None);
    } else {
        document(c, x, y, size, kind);
    }
}

// ============================================================================
// Line glyphs (sidebar, toolbar, menus)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideGlyph {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    Drive,
    Removable,
    Trash,
    TrashFull,
    /// A user-pinned folder in Favorites.
    Folder,
}

/// 1.5px-stroke outline glyph drawn inside a `size`×`size` box.
pub fn side_glyph(c: &mut Canvas, x: f32, y: f32, size: f32, g: SideGlyph, col: Rgba) {
    let u = size / 16.0;
    let sw = 1.5 * u.max(0.8);
    let p = |px: f32, py: f32| (x + px * u, y + py * u);
    match g {
        SideGlyph::Home => {
            c.polyline(&[p(2.0, 8.0), p(8.0, 2.5), p(14.0, 8.0)], sw, col);
            c.polyline(
                &[p(3.8, 6.8), p(3.8, 14.0), p(12.2, 14.0), p(12.2, 6.8)],
                sw,
                col,
            );
            c.polyline(
                &[p(6.6, 14.0), p(6.6, 10.0), p(9.4, 10.0), p(9.4, 14.0)],
                sw,
                col,
            );
        }
        SideGlyph::Desktop => {
            let (rx, ry) = p(1.5, 2.5);
            c.stroke_rrect(rx, ry, 13.0 * u, 9.0 * u, 1.6 * u, sw, col);
            c.line(
                p(8.0, 11.5).0,
                p(8.0, 11.5).1,
                p(8.0, 14.0).0,
                p(8.0, 14.0).1,
                sw,
                col,
            );
            c.line(
                p(5.0, 14.0).0,
                p(5.0, 14.0).1,
                p(11.0, 14.0).0,
                p(11.0, 14.0).1,
                sw,
                col,
            );
        }
        SideGlyph::Folder => {
            c.polyline(
                &[
                    p(1.8, 12.6),
                    p(1.8, 3.4),
                    p(6.2, 3.4),
                    p(7.8, 5.2),
                    p(14.2, 5.2),
                    p(14.2, 12.6),
                    p(1.8, 12.6),
                ],
                sw,
                col,
            );
            c.line(p(1.8, 7.4).0, p(1.8, 7.4).1, p(14.2, 7.4).0, p(14.2, 7.4).1, sw, col);
        }
        SideGlyph::Documents => {
            c.polyline(
                &[
                    p(9.5, 1.5),
                    p(3.0, 1.5),
                    p(3.0, 14.5),
                    p(13.0, 14.5),
                    p(13.0, 5.0),
                    p(9.5, 1.5),
                ],
                sw,
                col,
            );
            c.polyline(&[p(9.5, 1.5), p(9.5, 5.0), p(13.0, 5.0)], sw, col);
            c.line(
                p(5.5, 8.5).0,
                p(5.5, 8.5).1,
                p(10.5, 8.5).0,
                p(10.5, 8.5).1,
                sw * 0.8,
                col,
            );
            c.line(
                p(5.5, 11.3).0,
                p(5.5, 11.3).1,
                p(10.5, 11.3).0,
                p(10.5, 11.3).1,
                sw * 0.8,
                col,
            );
        }
        SideGlyph::Downloads => {
            c.stroke_circle(x + 8.0 * u, y + 8.0 * u, 6.5 * u, sw, col);
            c.line(
                p(8.0, 4.5).0,
                p(8.0, 4.5).1,
                p(8.0, 11.0).0,
                p(8.0, 11.0).1,
                sw,
                col,
            );
            c.polyline(&[p(5.2, 8.6), p(8.0, 11.3), p(10.8, 8.6)], sw, col);
        }
        SideGlyph::Pictures => {
            let (rx, ry) = p(1.5, 2.5);
            c.stroke_rrect(rx, ry, 13.0 * u, 11.0 * u, 2.0 * u, sw, col);
            c.polyline(
                &[
                    p(3.0, 12.0),
                    p(6.5, 8.0),
                    p(9.0, 10.5),
                    p(10.5, 9.0),
                    p(13.0, 11.5),
                ],
                sw,
                col,
            );
            c.fill_circle(x + 10.8 * u, y + 5.8 * u, 1.3 * u, col);
        }
        SideGlyph::Music => {
            c.polyline(
                &[p(6.0, 12.5), p(6.0, 3.0), p(13.0, 1.8), p(13.0, 11.0)],
                sw,
                col,
            );
            c.fill_circle(x + 4.3 * u, y + 12.6 * u, 2.1 * u, col);
            c.fill_circle(x + 11.3 * u, y + 11.2 * u, 2.1 * u, col);
        }
        SideGlyph::Videos => {
            let (rx, ry) = p(1.5, 3.0);
            c.stroke_rrect(rx, ry, 13.0 * u, 10.0 * u, 2.0 * u, sw, col);
            c.fill_convex(&[p(6.5, 5.6), p(6.5, 10.4), p(10.6, 8.0)], col);
        }
        SideGlyph::Drive | SideGlyph::Removable => {
            let (rx, ry) = p(1.5, 4.0);
            c.stroke_rrect(rx, ry, 13.0 * u, 8.0 * u, 2.0 * u, sw, col);
            c.fill_circle(x + 11.6 * u, y + 8.0 * u, 1.0 * u, col);
            if g == SideGlyph::Removable {
                c.line(
                    p(4.0, 8.0).0,
                    p(4.0, 8.0).1,
                    p(7.5, 8.0).0,
                    p(7.5, 8.0).1,
                    sw * 0.8,
                    col,
                );
            }
        }
        SideGlyph::Trash | SideGlyph::TrashFull => {
            c.line(
                p(2.0, 4.0).0,
                p(2.0, 4.0).1,
                p(14.0, 4.0).0,
                p(14.0, 4.0).1,
                sw,
                col,
            );
            c.polyline(
                &[p(6.0, 4.0), p(6.0, 2.0), p(10.0, 2.0), p(10.0, 4.0)],
                sw,
                col,
            );
            c.polyline(
                &[p(3.5, 4.0), p(4.5, 14.5), p(11.5, 14.5), p(12.5, 4.0)],
                sw,
                col,
            );
            if g == SideGlyph::TrashFull {
                c.fill_rrect(
                    x + 5.5 * u,
                    y + 6.0 * u,
                    5.0 * u,
                    6.5 * u,
                    1.0 * u,
                    col.alpha(0.55),
                );
            } else {
                c.line(
                    p(6.8, 6.8).0,
                    p(6.8, 6.8).1,
                    p(6.8, 12.0).0,
                    p(6.8, 12.0).1,
                    sw * 0.7,
                    col,
                );
                c.line(
                    p(9.2, 6.8).0,
                    p(9.2, 6.8).1,
                    p(9.2, 12.0).0,
                    p(9.2, 12.0).1,
                    sw * 0.7,
                    col,
                );
            }
        }
    }
}

/// Chevrons: `s` is the glyph extent, `w` the stroke width.
pub fn chevron_left(c: &mut Canvas, cx: f32, cy: f32, s: f32, w: f32, col: Rgba) {
    c.polyline(
        &[
            (cx + s * 0.25, cy - s * 0.5),
            (cx - s * 0.25, cy),
            (cx + s * 0.25, cy + s * 0.5),
        ],
        w,
        col,
    );
}

pub fn chevron_right(c: &mut Canvas, cx: f32, cy: f32, s: f32, w: f32, col: Rgba) {
    c.polyline(
        &[
            (cx - s * 0.25, cy - s * 0.5),
            (cx + s * 0.25, cy),
            (cx - s * 0.25, cy + s * 0.5),
        ],
        w,
        col,
    );
}

pub fn chevron_up(c: &mut Canvas, cx: f32, cy: f32, s: f32, w: f32, col: Rgba) {
    c.polyline(
        &[
            (cx - s * 0.5, cy + s * 0.25),
            (cx, cy - s * 0.25),
            (cx + s * 0.5, cy + s * 0.25),
        ],
        w,
        col,
    );
}

pub fn chevron_down(c: &mut Canvas, cx: f32, cy: f32, s: f32, w: f32, col: Rgba) {
    c.polyline(
        &[
            (cx - s * 0.5, cy - s * 0.25),
            (cx, cy + s * 0.25),
            (cx + s * 0.5, cy - s * 0.25),
        ],
        w,
        col,
    );
}

pub fn grid_glyph(c: &mut Canvas, cx: f32, cy: f32, col: Rgba) {
    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        c.fill_rrect(cx + dx * 3.4 - 2.6, cy + dy * 3.4 - 2.6, 5.2, 5.2, 1.3, col);
    }
}

pub fn list_glyph(c: &mut Canvas, cx: f32, cy: f32, col: Rgba) {
    for i in -1..=1 {
        let y = cy + i as f32 * 4.2;
        c.fill_circle(cx - 5.6, y, 1.2, col);
        c.line(cx - 2.6, y, cx + 6.4, y, 1.5, col);
    }
}

/// Finder's "Show Preview / Get Info" toolbar glyph: an `i` in a circle.
pub fn info_glyph(c: &mut Canvas, cx: f32, cy: f32, col: Rgba) {
    c.stroke_circle(cx, cy, 7.0, 1.5, col);
    c.fill_circle(cx, cy - 3.3, 1.1, col);
    c.line(cx, cy - 0.9, cx, cy + 3.9, 1.6, col);
}

pub fn magnifier(c: &mut Canvas, cx: f32, cy: f32, col: Rgba) {
    c.stroke_circle(cx - 1.2, cy - 1.2, 4.3, 1.5, col);
    c.line(cx + 2.0, cy + 2.0, cx + 5.0, cy + 5.0, 1.6, col);
}

pub fn clear_x(c: &mut Canvas, cx: f32, cy: f32, bg: Rgba, fg: Rgba) {
    c.fill_circle(cx, cy, 6.5, bg);
    c.line(cx - 2.4, cy - 2.4, cx + 2.4, cy + 2.4, 1.4, fg);
    c.line(cx + 2.4, cy - 2.4, cx - 2.4, cy + 2.4, 1.4, fg);
}

pub fn eject(c: &mut Canvas, cx: f32, cy: f32, col: Rgba) {
    c.fill_convex(
        &[(cx - 4.5, cy + 0.5), (cx + 4.5, cy + 0.5), (cx, cy - 4.5)],
        col,
    );
    c.fill_rrect(cx - 4.5, cy + 2.2, 9.0, 1.8, 0.6, col);
}

pub fn link_arrow(c: &mut Canvas, x: f32, y: f32, size: f32) {
    let s = size;
    c.fill_rrect(x, y, s, s, s * 0.22, Rgba::rgb(250, 250, 252));
    c.stroke_rrect(x, y, s, s, s * 0.22, 0.8, Rgba::new(0, 0, 0, 0.25));
    let col = Rgba::rgb(40, 40, 48);
    c.polyline(
        &[
            (x + s * 0.3, y + s * 0.72),
            (x + s * 0.3, y + s * 0.42),
            (x + s * 0.7, y + s * 0.42),
        ],
        s * 0.12,
        col,
    );
    c.polyline(
        &[
            (x + s * 0.55, y + s * 0.27),
            (x + s * 0.72, y + s * 0.42),
            (x + s * 0.55, y + s * 0.57),
        ],
        s * 0.12,
        col,
    );
}

/// Line icons for context menu rows (uniform 1.4 px stroke, ~13 px box).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuGlyph {
    None,
    Open,
    OpenWith,
    NewWindow,
    Terminal,
    Info,
    Pin,
    Rename,
    Copy,
    Cut,
    Paste,
    Path,
    Trash,
    Delete,
    Restore,
    NewFolder,
    NewFile,
    Grid,
    List,
    Eye,
    Refresh,
    App,
}

pub fn menu_glyph(c: &mut Canvas, cx: f32, cy: f32, g: MenuGlyph, col: Rgba) {
    let w = 1.4;
    let rect = |c: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32| {
        c.polyline(&[(cx + x0, cy + y0), (cx + x1, cy + y0), (cx + x1, cy + y1), (cx + x0, cy + y1), (cx + x0, cy + y0)], w, col);
    };
    match g {
        MenuGlyph::None => {}
        MenuGlyph::Open => {
            rect(c, -6.0, -4.0, 4.0, 6.0);
            c.line(cx - 1.0, cy + 1.0, cx + 6.0, cy - 6.0, w, col);
            c.polyline(&[(cx + 2.0, cy - 6.0), (cx + 6.0, cy - 6.0), (cx + 6.0, cy - 2.0)], w, col);
        }
        MenuGlyph::OpenWith | MenuGlyph::Grid => {
            for (dx, dy) in [(-3.3, -3.3), (3.3, -3.3), (-3.3, 3.3), (3.3, 3.3)] {
                c.stroke_rrect(cx + dx - 2.4, cy + dy - 2.4, 4.8, 4.8, 1.2, w, col);
            }
        }
        MenuGlyph::NewWindow => {
            rect(c, -6.0, -5.0, 6.0, 5.0);
            c.line(cx - 6.0, cy - 2.2, cx + 6.0, cy - 2.2, w, col);
        }
        MenuGlyph::Terminal => {
            c.stroke_rrect(cx - 6.5, cy - 5.0, 13.0, 10.0, 2.0, w, col);
            c.polyline(&[(cx - 4.0, cy - 2.0), (cx - 1.5, cy), (cx - 4.0, cy + 2.0)], w, col);
            c.line(cx + 0.5, cy + 2.5, cx + 3.5, cy + 2.5, w, col);
        }
        MenuGlyph::Info => {
            c.stroke_circle(cx, cy, 6.0, w, col);
            c.line(cx, cy - 0.5, cx, cy + 3.5, w, col);
            c.fill_circle(cx, cy - 3.0, 0.9, col);
        }
        MenuGlyph::Pin => {
            c.polyline(&[(cx - 3.0, cy - 6.0), (cx + 3.0, cy - 6.0)], w, col);
            c.polyline(&[(cx - 2.0, cy - 6.0), (cx - 2.0, cy - 1.0), (cx - 4.5, cy - 1.0), (cx + 4.5, cy - 1.0), (cx + 2.0, cy - 1.0), (cx + 2.0, cy - 6.0)], w, col);
            c.line(cx, cy - 1.0, cx, cy + 6.5, w, col);
        }
        MenuGlyph::Rename => {
            c.polyline(&[(cx - 5.5, cy + 5.5), (cx - 5.0, cy + 2.5), (cx + 3.0, cy - 5.5), (cx + 5.5, cy - 3.0), (cx - 2.5, cy + 5.0), (cx - 5.5, cy + 5.5)], w, col);
        }
        MenuGlyph::Copy => {
            c.stroke_rrect(cx - 3.0, cy - 6.0, 8.5, 9.0, 1.5, w, col);
            c.polyline(&[(cx - 5.5, cy - 3.0), (cx - 5.5, cy + 6.0), (cx + 2.5, cy + 6.0)], w, col);
        }
        MenuGlyph::Cut => {
            c.stroke_circle(cx - 3.5, cy + 3.5, 2.3, w, col);
            c.stroke_circle(cx + 3.5, cy + 3.5, 2.3, w, col);
            c.line(cx - 2.0, cy + 1.5, cx + 4.0, cy - 6.0, w, col);
            c.line(cx + 2.0, cy + 1.5, cx - 4.0, cy - 6.0, w, col);
        }
        MenuGlyph::Paste => {
            c.stroke_rrect(cx - 5.0, cy - 4.5, 10.0, 10.5, 1.5, w, col);
            c.stroke_rrect(cx - 2.0, cy - 6.5, 4.0, 3.0, 1.0, w, col);
        }
        MenuGlyph::Path => {
            c.line(cx - 6.0, cy + 1.0, cx - 2.5, cy + 1.0, w, col);
            c.line(cx - 1.0, cy + 5.0, cx + 3.0, cy - 5.0, w, col);
            c.line(cx + 3.5, cy + 1.0, cx + 6.0, cy + 1.0, w, col);
        }
        MenuGlyph::Trash | MenuGlyph::Delete => {
            c.line(cx - 6.0, cy - 4.0, cx + 6.0, cy - 4.0, w, col);
            c.polyline(&[(cx - 2.0, cy - 4.0), (cx - 1.5, cy - 6.0), (cx + 1.5, cy - 6.0), (cx + 2.0, cy - 4.0)], w, col);
            c.polyline(&[(cx - 4.5, cy - 4.0), (cx - 3.5, cy + 6.0), (cx + 3.5, cy + 6.0), (cx + 4.5, cy - 4.0)], w, col);
            if g == MenuGlyph::Delete {
                c.line(cx - 1.8, cy - 1.0, cx + 1.8, cy + 3.0, w, col);
                c.line(cx + 1.8, cy - 1.0, cx - 1.8, cy + 3.0, w, col);
            } else {
                c.line(cx - 1.0, cy - 1.5, cx - 1.0, cy + 3.5, w, col);
                c.line(cx + 1.0, cy - 1.5, cx + 1.0, cy + 3.5, w, col);
            }
        }
        MenuGlyph::Restore => {
            let n = 14;
            let mut pts = Vec::new();
            for k in 0..=n {
                let a = (200.0 + 250.0 * k as f32 / n as f32).to_radians();
                pts.push((cx + 5.5 * a.cos(), cy + 5.5 * a.sin()));
            }
            c.polyline(&pts, w, col);
            let (x0, y0) = pts[0];
            c.polyline(&[(x0 - 0.5, y0 - 3.2), (x0, y0), (x0 + 3.0, y0 - 0.6)], w, col);
        }
        MenuGlyph::NewFolder => {
            c.polyline(&[(cx - 6.0, cy + 4.5), (cx - 6.0, cy - 4.5), (cx - 2.0, cy - 4.5), (cx - 0.5, cy - 3.0), (cx + 6.0, cy - 3.0), (cx + 6.0, cy + 4.5), (cx - 6.0, cy + 4.5)], w, col);
            c.line(cx, cy - 0.5, cx, cy + 3.5, w, col);
            c.line(cx - 2.0, cy + 1.5, cx + 2.0, cy + 1.5, w, col);
        }
        MenuGlyph::NewFile => {
            c.polyline(&[(cx - 4.5, cy - 6.0), (cx + 1.5, cy - 6.0), (cx + 4.5, cy - 3.0), (cx + 4.5, cy + 6.0), (cx - 4.5, cy + 6.0), (cx - 4.5, cy - 6.0)], w, col);
            c.line(cx - 2.0, cy + 0.5, cx + 2.0, cy + 0.5, w, col);
            c.line(cx - 2.0, cy + 3.0, cx + 2.0, cy + 3.0, w, col);
        }
        MenuGlyph::List => {
            for dy in [-4.0, 0.0, 4.0] {
                c.fill_circle(cx - 5.0, cy + dy, 1.0, col);
                c.line(cx - 2.5, cy + dy, cx + 6.0, cy + dy, w, col);
            }
        }
        MenuGlyph::Eye => {
            let mut top = Vec::new();
            let mut bot = Vec::new();
            for k in 0..=12 {
                let x = -6.5 + 13.0 * k as f32 / 12.0;
                let y = 4.2 * (1.0 - (x / 6.5).powi(2));
                top.push((cx + x, cy - y));
                bot.push((cx + x, cy + y));
            }
            c.polyline(&top, w, col);
            c.polyline(&bot, w, col);
            c.stroke_circle(cx, cy, 2.0, w, col);
        }
        MenuGlyph::Refresh => {
            let n = 16;
            let mut pts = Vec::new();
            for k in 0..=n {
                let a = (-60.0 + 290.0 * k as f32 / n as f32).to_radians();
                pts.push((cx + 5.0 * a.cos(), cy + 5.0 * a.sin()));
            }
            c.polyline(&pts, w, col);
            let (x0, y0) = pts[0];
            c.polyline(&[(x0 - 3.2, y0 - 0.4), (x0, y0), (x0 + 0.4, y0 + 3.0)], w, col);
        }
        MenuGlyph::App => {
            c.fill_rrect(cx - 6.0, cy - 6.0, 12.0, 12.0, 3.2, col.alpha(0.22));
            c.stroke_rrect(cx - 6.0, cy - 6.0, 12.0, 12.0, 3.2, w, col);
            c.fill_circle(cx, cy, 2.0, col);
        }
    }
}
