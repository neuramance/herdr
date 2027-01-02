use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};

use crate::app::state::Palette;

const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

const LOW_BAND_THRESHOLD: f32 = 0.19;
const STACK_CURVE_CAP: usize = 768;

#[derive(Clone, Copy, Debug)]
pub(crate) struct DitherAreaChart<'a> {
    pub(crate) points: &'a [f32],
    pub(crate) ref_line: Option<f32>,
    pub(crate) grid_lines: &'a [f32],
    pub(crate) focus_index: Option<usize>,
    pub(crate) dim: f32,
}

#[derive(Clone, Copy)]
struct Rgb(f32, f32, f32);

impl Rgb {
    fn from_u8(r: u8, g: u8, b: u8) -> Self {
        Self(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    }

    fn from_color(color: Color) -> Option<Self> {
        match color {
            Color::Rgb(r, g, b) => Some(Self::from_u8(r, g, b)),
            _ => None,
        }
    }

    fn luma(self) -> f32 {
        0.2126 * self.0 + 0.7152 * self.1 + 0.0722 * self.2
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self(
            self.0 + (other.0 - self.0) * t,
            self.1 + (other.1 - self.1) * t,
            self.2 + (other.2 - self.2) * t,
        )
    }

    fn to_u8(self) -> [u8; 3] {
        [to_u8(self.0), to_u8(self.1), to_u8(self.2)]
    }
}

struct DitherTheme {
    bg_u8: [u8; 3],
    stroke: Rgb,
    grid_u8: [u8; 3],
    ref_line_u8: [u8; 3],
    primary_tiers: [[u8; 3]; 4],
    low_tiers: [[u8; 3]; 4],
    sparkle_u8: [u8; 3],
}

impl DitherTheme {
    fn from_palette(palette: &Palette, dim: f32) -> Self {
        let dim = dim.clamp(0.2, 1.0);
        let bg = resolve_canvas_bg(palette);
        let dark = bg.luma() < 0.45;

        let text = Rgb::from_color(palette.text).unwrap_or_else(|| {
            if dark {
                Rgb::from_u8(248, 250, 252)
            } else {
                Rgb::from_u8(15, 23, 42)
            }
        });
        let primary = Rgb::from_color(palette.blue).unwrap_or_else(|| {
            if dark {
                Rgb::from_u8(96, 165, 250)
            } else {
                Rgb::from_u8(37, 99, 235)
            }
        });
        let yellow = Rgb::from_color(palette.yellow).unwrap_or_else(|| {
            if dark {
                Rgb::from_u8(250, 204, 21)
            } else {
                Rgb::from_u8(161, 98, 7)
            }
        });
        let green = Rgb::from_color(palette.green).unwrap_or_else(|| {
            if dark {
                Rgb::from_u8(74, 222, 128)
            } else {
                Rgb::from_u8(22, 163, 74)
            }
        });
        let surface_dim = Rgb::from_color(palette.surface_dim).unwrap_or_else(|| {
            if dark {
                Rgb::from_u8(38, 38, 41)
            } else {
                Rgb::from_u8(208, 208, 214)
            }
        });
        let overlay = Rgb::from_color(palette.overlay0).unwrap_or_else(|| {
            if dark {
                Rgb::from_u8(119, 119, 119)
            } else {
                Rgb::from_u8(113, 113, 122)
            }
        });

        let low_accent = if dark {
            yellow.lerp(green, 0.30)
        } else {
            yellow.lerp(green, 0.42)
        };
        let stroke = bg.lerp(text, dim);
        let grid_u8 = bg
            .lerp(surface_dim, if dark { 0.85 } else { 0.90 })
            .lerp(overlay, if dark { 0.14 } else { 0.12 })
            .to_u8();
        let ref_line_u8 = bg.lerp(overlay, if dark { 0.42 } else { 0.36 }).to_u8();

        let weights = if dark {
            [0.40, 0.62, 0.84, 1.00]
        } else {
            [0.32, 0.54, 0.78, 0.98]
        };
        let primary_tiers = weights.map(|w| bg.lerp(primary, w * dim).to_u8());
        let low_tiers = weights.map(|w| bg.lerp(low_accent, w * dim).to_u8());
        let sparkle_target = if dark {
            primary.lerp(text, 0.78)
        } else {
            primary.lerp(green, 0.38)
        };
        let sparkle_u8 = bg.lerp(sparkle_target, 0.96 * dim).to_u8();

        Self {
            bg_u8: bg.to_u8(),
            stroke,
            grid_u8,
            ref_line_u8,
            primary_tiers,
            low_tiers,
            sparkle_u8,
        }
    }
}

fn resolve_canvas_bg(palette: &Palette) -> Rgb {
    Rgb::from_color(palette.sidebar_bg)
        .or_else(|| Rgb::from_color(palette.panel_bg))
        .unwrap_or_else(|| {
            if Rgb::from_color(palette.text).is_some_and(|c| c.luma() < 0.45) {
                Rgb::from_u8(244, 244, 246)
            } else {
                Rgb::from_u8(17, 17, 17)
            }
        })
}

pub(crate) fn dither_chart_accent(palette: &Palette) -> Color {
    match palette.blue {
        Color::Reset => {
            if resolve_canvas_bg(palette).luma() < 0.45 {
                Color::Rgb(96, 165, 250)
            } else {
                Color::Rgb(37, 99, 235)
            }
        }
        color => color,
    }
}

pub(crate) fn dither_chart_palette_signature(palette: &Palette) -> u64 {
    let mut hasher = DefaultHasher::new();
    for color in [
        palette.panel_bg,
        palette.sidebar_bg,
        palette.surface_dim,
        palette.overlay0,
        palette.text,
        palette.blue,
        palette.yellow,
        palette.green,
    ] {
        crate::protocol::color_to_u32(color).hash(&mut hasher);
    }
    hasher.finish()
}

pub(crate) fn rasterize_dither_area_rgba(
    width: u32,
    height: u32,
    chart: &DitherAreaChart<'_>,
    palette: &Palette,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }

    let theme = DitherTheme::from_palette(palette, chart.dim);
    let mut buf = vec![0u8; w * h * 4];
    let bg_px = [theme.bg_u8[0], theme.bg_u8[1], theme.bg_u8[2], 255];
    for px in buf.chunks_exact_mut(4) {
        px.copy_from_slice(&bg_px);
    }

    let pad_x0 = 6usize.min(w / 8);
    let pad_x1 = 6usize.min(w / 8);
    let pad_y0 = 7usize.min(h / 6);
    let pad_y1 = 5usize.min(h / 8);
    let x0 = pad_x0;
    let x1 = w.saturating_sub(pad_x1 + 1);
    let y0 = pad_y0;
    let y1 = h.saturating_sub(pad_y1 + 1);
    if x1 <= x0 + 8 || y1 <= y0 + 8 {
        return buf;
    }

    draw_hline(&mut buf, w, x0, x1, y1, theme.grid_u8);
    if chart.points.len() < 2 {
        return buf;
    }

    let ph = (y1 - y0) as f32;
    for &level in chart.grid_lines {
        if level.is_finite() {
            let gy = (y1 as f32 - level.clamp(0.0, 1.0) * ph).round() as usize;
            if gy >= y0 && gy < y1 {
                draw_hline(&mut buf, w, x0, x1, gy, theme.grid_u8);
            }
        }
    }
    if let Some(rl) = chart.ref_line.filter(|v| v.is_finite()) {
        let ry = (y1 as f32 - rl.clamp(0.0, 1.0) * ph).round() as usize;
        if ry >= y0 && ry <= y1 {
            draw_hline(&mut buf, w, x0, x1, ry, theme.ref_line_u8);
        }
    }

    let pw_cols = x1 - x0 + 1;
    let pw_f = (x1 - x0) as f32;
    let mut stack_val = [0.0f32; STACK_CURVE_CAP];
    let mut stack_y = [0.0f32; STACK_CURVE_CAP];
    let mut heap_val = Vec::new();
    let mut heap_y = Vec::new();
    let (curve_val, curve_y): (&mut [f32], &mut [f32]) = if pw_cols <= STACK_CURVE_CAP {
        (&mut stack_val[..pw_cols], &mut stack_y[..pw_cols])
    } else {
        heap_val.resize(pw_cols, 0.0);
        heap_y.resize(pw_cols, 0.0);
        (&mut heap_val[..], &mut heap_y[..])
    };
    for col in 0..pw_cols {
        let u = col as f32 / pw_f;
        let val = eval_linear(chart.points, u);
        curve_val[col] = val;
        curve_y[col] = y1 as f32 - val * ph;
    }

    if let Some(focus) = chart.focus_index {
        let idx = focus.min(chart.points.len() - 1);
        if idx > 0 && idx + 1 < chart.points.len() {
            let fx = x0 + ((idx as f32 / (chart.points.len() - 1) as f32) * pw_f).round() as usize;
            draw_dotted_vline(&mut buf, w, fx.min(x1), y0, y1, theme.ref_line_u8);
        }
    }

    let pitch = ((ph / 24.0).round() as usize).clamp(4, 8);
    let max_dot = ((pitch * 2 + 1) / 3).max(2);
    let tier_sizes = [
        max_dot.saturating_sub(2).max(1),
        max_dot.saturating_sub(1).max(2).min(max_dot),
        max_dot.saturating_sub(1).max(2).min(max_dot),
        max_dot,
    ];

    let cols_grid = pw_cols.div_ceil(pitch);
    let rows_grid = (y1 - y0).div_ceil(pitch);
    let grid_bottom = y1;

    for gy in 0..rows_grid {
        let cell_bottom = grid_bottom.saturating_sub(gy * pitch);
        let cell_top = cell_bottom.saturating_sub(pitch - 1);
        let cy = (cell_top + cell_bottom) / 2;
        if cy < y0 || cy > y1 {
            continue;
        }
        for gx in 0..cols_grid {
            let cell_left = x0 + gx * pitch;
            let cell_right = (cell_left + pitch - 1).min(x1);
            let cx = (cell_left + cell_right) / 2;
            let col = cx - x0;
            let top_y = curve_y[col];
            if (cy as f32) < top_y + 1.0 {
                continue;
            }
            let val = curve_val[col];
            let span = (y1 as f32 - top_y).max(1.0);
            let depth_below = ((cy as f32 - top_y) / span).clamp(0.0, 1.0);

            let bayer = (BAYER4[gy & 3][gx & 3] as f32 + 0.5) * (1.0 / 16.0);
            let hash_u8 = cell_hash(gx as u32, gy as u32);
            let pattern = bayer * 0.72 + (hash_u8 as f32 * (1.0 / 255.0)) * 0.28;
            let energy = 0.66 + 0.24 * (1.0 - depth_below) + 0.12 * val;
            let score = energy - 0.54 * pattern;

            let tier = if score >= 0.62 {
                3
            } else if score >= 0.44 {
                2
            } else if score >= 0.26 {
                1
            } else {
                0
            };

            let is_low = curve_val[cell_left - x0..=cell_right - x0]
                .iter()
                .copied()
                .fold(val, f32::min)
                <= LOW_BAND_THRESHOLD;
            let is_sparkle =
                !is_low && val > 0.22 && depth_below > 0.16 && depth_below < 0.88 && hash_u8 == 251;

            let (dot_size, color) = if is_sparkle {
                (tier_sizes[2], theme.sparkle_u8)
            } else if is_low {
                (tier_sizes[tier.max(1)], theme.low_tiers[tier.max(1)])
            } else {
                (tier_sizes[tier], theme.primary_tiers[tier])
            };

            let half_lo = dot_size / 2;
            let dx0 = cx.saturating_sub(half_lo).max(x0);
            let dx1 = (dx0 + dot_size - 1).min(x1);
            let dy0 = cy.saturating_sub(half_lo).max(y0);
            let dy1 = (dy0 + dot_size - 1).min(y1);

            for px in dx0..=dx1 {
                let clip_top = curve_y[px - x0].ceil() as usize;
                let y_start = dy0.max(clip_top);
                if y_start > dy1 {
                    continue;
                }
                for py in y_start..=dy1 {
                    let idx = (py * w + px) * 4;
                    buf[idx] = color[0];
                    buf[idx + 1] = color[1];
                    buf[idx + 2] = color[2];
                }
            }
        }
    }

    let stroke_w = (ph / 88.0).clamp(1.75, 2.25);
    let half = stroke_w * 0.5;
    let last_col = pw_cols - 1;
    let iy_min = y0.saturating_sub(2);
    let iy_max = (y1 + 1).min(h - 1);

    for col in 0..pw_cols {
        let px = x0 + col;
        let cy = curve_y[col];
        let cy_prev = curve_y[col.saturating_sub(1)];
        let cy_next = curve_y[(col + 1).min(last_col)];
        let seg_lo = cy.min(cy_prev).min(cy_next);
        let seg_hi = cy.max(cy_prev).max(cy_next);
        let slope = 0.5 * (cy_next - cy_prev);
        let inv_norm = 1.0 / (1.0 + slope * slope).sqrt();

        let py0 = ((seg_lo - half - 1.5).floor().max(iy_min as f32)) as usize;
        let py1 = ((seg_hi + half + 1.5).ceil().min(iy_max as f32)) as usize;
        for py in py0..=py1 {
            let dy = py as f32 - cy;
            let dist_y = if (py as f32) < seg_lo {
                seg_lo - py as f32
            } else if (py as f32) > seg_hi {
                py as f32 - seg_hi
            } else {
                0.0
            };
            let perp = (dy.abs() * inv_norm).max(dist_y);
            let cov = (half + 0.55 - perp).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(&mut buf, w, px, py, theme.stroke, cov);
            }
        }
    }

    buf
}

pub(crate) fn render_dither_area_braille(
    buffer: &mut Buffer,
    rect: Rect,
    chart: &DitherAreaChart<'_>,
    palette: &Palette,
) {
    let cols = usize::from(rect.width);
    let rows = usize::from(rect.height);
    if cols == 0 || rows == 0 {
        return;
    }

    let sub_w = cols * 2;
    let sub_h = rows * 4;
    let cell_count = cols * rows;
    let mut dots = vec![0u8; cell_count];
    let mut has_stroke = vec![false; cell_count];
    let mut is_low_cell = vec![false; cell_count];

    if chart.points.len() >= 2 {
        let mut prev_sy: Option<usize> = None;
        for sx in 0..sub_w {
            let u = sx as f32 / sub_w.saturating_sub(1).max(1) as f32;
            let val = eval_linear(chart.points, u);
            let top_sy = ((1.0 - val) * sub_h.saturating_sub(1) as f32).round() as usize;
            let low = val <= LOW_BAND_THRESHOLD;

            let lo = prev_sy.map_or(top_sy, |p| p.min(top_sy));
            let hi = prev_sy.map_or(top_sy, |p| p.max(top_sy));
            for sy in lo..=hi {
                let idx = (sy / 4) * cols + (sx / 2);
                dots[idx] |= braille_bit(sx & 1, sy & 3);
                has_stroke[idx] = true;
            }
            prev_sy = Some(top_sy);

            let span = sub_h.saturating_sub(top_sy).max(1) as f32;
            for sy in (top_sy + 1)..sub_h {
                let depth_below = (sy - top_sy) as f32 / span;
                let density = 0.62 - 0.18 * depth_below;
                let threshold = (BAYER4[sy & 3][sx & 3] as f32 + 0.5) * (1.0 / 16.0);
                if density > threshold {
                    let idx = (sy / 4) * cols + (sx / 2);
                    dots[idx] |= braille_bit(sx & 1, sy & 3);
                    if low {
                        is_low_cell[idx] = true;
                    }
                }
            }
        }
    }

    let stroke_fg = palette.text;
    let fill_fg = dither_chart_accent(palette);
    let low_fg = palette.yellow;
    for ry in 0..rows {
        for rx in 0..cols {
            let idx = ry * cols + rx;
            let ch = char::from_u32(0x2800 + u32::from(dots[idx])).unwrap_or(' ');
            let fg = if has_stroke[idx] {
                stroke_fg
            } else if is_low_cell[idx] {
                low_fg
            } else {
                fill_fg
            };
            if let Some(cell) = buffer.cell_mut((rect.x + rx as u16, rect.y + ry as u16)) {
                let mut sym = [0u8; 4];
                cell.set_symbol(ch.encode_utf8(&mut sym));
                cell.set_style(Style::default().fg(fg).bg(palette.sidebar_bg));
            }
        }
    }
}

pub(crate) fn eval_linear(samples: &[f32], u: f32) -> f32 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    if n == 1 {
        return samples[0].clamp(0.0, 1.0);
    }
    let pos = u.clamp(0.0, 1.0) * (n - 1) as f32;
    let i = (pos.floor() as usize).min(n - 2);
    let t = pos - i as f32;
    let a = samples[i];
    let b = samples[i + 1];
    (a + (b - a) * t).clamp(0.0, 1.0)
}

#[inline]
fn braille_bit(x: usize, y: usize) -> u8 {
    match (x, y) {
        (0, 0) => 0x01,
        (0, 1) => 0x02,
        (0, 2) => 0x04,
        (1, 0) => 0x08,
        (1, 1) => 0x10,
        (1, 2) => 0x20,
        (0, 3) => 0x40,
        _ => 0x80,
    }
}

#[inline]
fn cell_hash(gx: u32, gy: u32) -> u8 {
    let mut h = gx.wrapping_mul(0x9e37_79b1) ^ gy.wrapping_mul(0x85eb_ca77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    ((h ^ (h >> 12)) & 0xff) as u8
}

#[inline]
fn draw_hline(buf: &mut [u8], w: usize, x0: usize, x1: usize, y: usize, rgb: [u8; 3]) {
    let row = y * w;
    for x in x0..=x1 {
        let idx = (row + x) * 4;
        buf[idx] = rgb[0];
        buf[idx + 1] = rgb[1];
        buf[idx + 2] = rgb[2];
    }
}

#[inline]
fn draw_dotted_vline(buf: &mut [u8], w: usize, x: usize, y0: usize, y1: usize, rgb: [u8; 3]) {
    let mut y = y0;
    while y <= y1 {
        let idx = (y * w + x) * 4;
        buf[idx] = rgb[0];
        buf[idx + 1] = rgb[1];
        buf[idx + 2] = rgb[2];
        y += 2;
    }
}

#[inline]
fn blend_pixel(buf: &mut [u8], w: usize, x: usize, y: usize, color: Rgb, alpha: f32) {
    let idx = (y * w + x) * 4;
    let inv = 1.0 - alpha;
    let dr = buf[idx] as f32 * (1.0 / 255.0);
    let dg = buf[idx + 1] as f32 * (1.0 / 255.0);
    let db = buf[idx + 2] as f32 * (1.0 / 255.0);
    buf[idx] = to_u8(dr * inv + color.0 * alpha);
    buf[idx + 1] = to_u8(dg * inv + color.1 * alpha);
    buf[idx + 2] = to_u8(db * inv + color.2 * alpha);
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_interpolation_stays_within_sample_bounds_across_sharp_steps() {
        let samples = [0.1, 0.1, 0.95, 0.95, 0.01, 0.01, 0.01];
        for step in 0..=200 {
            let u = step as f32 / 200.0;
            let v = eval_linear(&samples, u);
            assert!((0.01..=0.95).contains(&v), "out of bounds at u={u}: {v}");
        }
    }

    #[test]
    fn rasterizes_dither_matrix_and_crisp_contour_in_dark_and_light_themes() {
        let samples = [
            0.10, 0.11, 0.62, 0.84, 0.78, 0.82, 0.55, 0.68, 0.52, 0.61, 0.44, 0.36, 0.14, 0.42,
            0.48, 0.38, 0.13, 0.46, 0.44, 0.34,
        ];
        let chart = DitherAreaChart {
            points: &samples,
            ref_line: Some(0.5),
            grid_lines: &[0.95],
            focus_index: Some(samples.len() - 1),
            dim: 1.0,
        };
        for palette in [Palette::catppuccin(), Palette::catppuccin_latte()] {
            let rgba = rasterize_dither_area_rgba(512, 224, &chart, &palette);
            assert_eq!(rgba.len(), 512 * 224 * 4);
            let bg = (rgba[0], rgba[1], rgba[2]);
            let mut distinct_rgb = std::collections::HashSet::new();
            let mut non_bg = 0usize;
            for px in rgba.chunks_exact(4) {
                assert_eq!(px[3], 255);
                let rgb = (px[0], px[1], px[2]);
                distinct_rgb.insert(rgb);
                if rgb != bg {
                    non_bg += 1;
                }
            }
            assert!(
                distinct_rgb.len() >= 10,
                "expected multi-tier dither palette, got {}",
                distinct_rgb.len()
            );
            assert!(
                non_bg > 5_000 && non_bg < 512 * 224 / 2,
                "expected spaced dither matrix with background gutters, got {non_bg}"
            );
        }
    }

    #[test]
    fn latte_palette_with_reset_sidebar_bg_resolves_light_background() {
        let bg = resolve_canvas_bg(&Palette::catppuccin_latte());
        assert!(bg.luma() > 0.8, "expected light bg, got luma {}", bg.luma());
        let dark_bg = resolve_canvas_bg(&Palette::catppuccin());
        assert!(
            dark_bg.luma() < 0.2,
            "expected dark bg, got luma {}",
            dark_bg.luma()
        );
    }

    #[test]
    fn braille_fallback_renders_contour_and_dithered_fill() {
        let samples = [0.12, 0.72, 0.86, 0.54, 0.62, 0.14, 0.48, 0.42];
        let chart = DitherAreaChart {
            points: &samples,
            ref_line: None,
            grid_lines: &[],
            focus_index: None,
            dim: 1.0,
        };
        let palette = Palette::catppuccin();
        let rect = Rect::new(0, 0, 18, 4);
        let mut buffer = Buffer::empty(rect);
        render_dither_area_braille(&mut buffer, rect, &chart, &palette);

        let stroke_cells = buffer
            .content
            .iter()
            .filter(|cell| cell.symbol() != "\u{2800}" && cell.fg == palette.text)
            .count();
        let fill_cells = buffer
            .content
            .iter()
            .filter(|cell| {
                cell.symbol() != "\u{2800}"
                    && (cell.fg == palette.blue || cell.fg == palette.yellow)
            })
            .count();
        assert!(
            stroke_cells >= 8,
            "expected contour cells, got {stroke_cells}"
        );
        assert!(
            fill_cells >= 6,
            "expected dither fill cells, got {fill_cells}"
        );
    }
}
