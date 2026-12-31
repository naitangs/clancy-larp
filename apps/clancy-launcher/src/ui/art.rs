//! Vector skyline backdrop for the Clancy N. launcher stage.
//!
//! Draws a vertical slate gradient, crimson sun, mid-ground city skyline silhouette,
//! and foreground horizon silhouette matching the `viewBox="0 0 1200 600"` composition
//! with `xMidYMax slice` aspect-preserving framing.

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, pos2};

const VIEW_W: f32 = 1200.0;
const VIEW_H: f32 = 600.0;

const SKY_TOP: Color32 = Color32::from_rgb(0x38, 0x3A, 0x41);
const SKY_MID: Color32 = Color32::from_rgb(0x24, 0x26, 0x2B);
const SKY_BOT: Color32 = Color32::from_rgb(0x14, 0x15, 0x18);
const SUN: Color32 = Color32::from_rgb(0x9E, 0x36, 0x3D);
const CITY_MID: Color32 = Color32::from_rgb(0x4A, 0x4D, 0x55);
const CITY_FRONT: Color32 = Color32::from_rgb(0x17, 0x18, 0x1B);

/// Paints the full stage background inside `rect`, fading the vector art by `alpha`
/// (`1.0` on Home, `0.55` on content pages).
pub(super) fn paint_stage(painter: &Painter, rect: Rect, alpha: f32) {
    // Vertical 3-stop sky gradient (0% -> 60% -> 100%).
    let mid_y = rect.top() + rect.height() * 0.60;
    let mut mesh = Mesh::default();
    let v = |x, y, col| eframe::egui::epaint::Vertex { pos: pos2(x, y), uv: Pos2::ZERO, color: col };
    mesh.vertices.push(v(rect.left(), rect.top(), SKY_TOP));
    mesh.vertices.push(v(rect.right(), rect.top(), SKY_TOP));
    mesh.vertices.push(v(rect.left(), mid_y, SKY_MID));
    mesh.vertices.push(v(rect.right(), mid_y, SKY_MID));
    mesh.vertices.push(v(rect.left(), rect.bottom(), SKY_BOT));
    mesh.vertices.push(v(rect.right(), rect.bottom(), SKY_BOT));
    mesh.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2, 2, 3, 4, 3, 5, 4]);
    painter.add(Shape::mesh(mesh));

    // Aspect-preserving `xMidYMax slice` mapping from viewBox 1200x600 into `rect`.
    let sx = rect.width() / VIEW_W;
    let sy = rect.height() / VIEW_H;
    let scale = sx.max(sy);
    let draw_w = VIEW_W * scale;
    let draw_h = VIEW_H * scale;
    let ox = rect.center().x - draw_w * 0.5;
    let oy = rect.bottom() - draw_h;
    let map = |x: f32, y: f32| pos2(ox + x * scale, oy + y * scale);
    let tint = |c: Color32| c.gamma_multiply(alpha);

    let clip = painter.with_clip_rect(rect);

    // Crimson sun: cx=760, cy=330, r=190.
    clip.circle_filled(map(760.0, 330.0), 190.0 * scale, tint(SUN));

    // Mid-ground skyline silhouette (rectangles rising from y=600, decomposed cleanly for convex fill).
    let mid_col = tint(CITY_MID);
    let buildings: &[(f32, f32, f32)] = &[
        (0.0, 70.0, 400.0),
        (70.0, 160.0, 340.0),
        (160.0, 220.0, 430.0),
        (220.0, 270.0, 290.0),
        (270.0, 310.0, 250.0),
        (310.0, 400.0, 430.0),
        (400.0, 510.0, 360.0),
        (510.0, 590.0, 450.0),
        (590.0, 660.0, 250.0),
        (660.0, 750.0, 420.0),
        (750.0, 850.0, 330.0),
        (850.0, 920.0, 390.0),
        (920.0, 1000.0, 300.0),
        (1000.0, 1090.0, 420.0),
        (1090.0, 1200.0, 370.0),
    ];
    for &(x0, x1, top_y) in buildings {
        let b = Rect::from_min_max(map(x0, top_y), map(x1, VIEW_H));
        clip.rect_filled(b, 0.0, mid_col);
    }

    // Foreground angled silhouette (triangulated strip along the bottom edge).
    let front_col = tint(CITY_FRONT);
    let ridge: &[(f32, f32)] = &[
        (0.0, 500.0),
        (130.0, 470.0),
        (130.0, 420.0),
        (210.0, 420.0),
        (210.0, 490.0),
        (400.0, 510.0),
        (490.0, 450.0),
        (550.0, 450.0),
        (550.0, 500.0),
        (790.0, 525.0),
        (920.0, 460.0),
        (1020.0, 460.0),
        (1020.0, 510.0),
        (1200.0, 490.0),
    ];
    let mut front = Mesh::default();
    for (i, &(rx, ry)) in ridge.iter().enumerate() {
        front.vertices.push(v(map(rx, ry).x, map(rx, ry).y, front_col));
        front.vertices.push(v(map(rx, VIEW_H).x, map(rx, VIEW_H).y, front_col));
        if i > 0 {
            let base = (i as u32 - 1) * 2;
            front.indices.extend_from_slice(&[base, base + 2, base + 1, base + 1, base + 2, base + 3]);
        }
    }
    clip.add(Shape::mesh(front));
}
