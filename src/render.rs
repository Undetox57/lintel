use std::fs;
use std::path::Path;
use std::process::Command;

use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use resvg::tiny_skia::{
    FillRule, Paint, Path as SkiaPath, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

use crate::config::{Config, Rgba};
use crate::icons::IconLoader;
use crate::model::{Notification, Urgency};

const REGULAR_FONT_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/liberation2/LiberationSans-Regular.ttf",
    "/usr/share/fonts/opentype/cantarell/Cantarell-Regular.otf",
];

const BOLD_FONT_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation2/LiberationSans-Bold.ttf",
    "/usr/share/fonts/opentype/cantarell/Cantarell-Bold.otf",
];

const ICON_GAP: f32 = 12.0;
const ACTION_ROW_GAP: f32 = 10.0;
const ACTION_BTN_HEIGHT: f32 = 26.0;
const ACTION_BTN_GAP: f32 = 6.0;
const OVERFLOW_PILL_HEIGHT: f32 = 26.0;

#[derive(Debug, Clone)]
pub struct ActionRect {
    pub key: String,
    pub x_start: f32,
    pub x_end: f32,
    pub y_start: f32,
    pub y_end: f32,
}

#[derive(Debug, Clone)]
pub struct CardRect {
    pub id: u32,
    pub y_start: f32,
    pub y_end: f32,
    pub actions: Vec<ActionRect>,
}

pub struct RenderOutput {
    pub pixmap: Pixmap,
    pub logical_width: u32,
    pub logical_height: u32,
    pub cards: Vec<CardRect>,
}

struct PreparedCard<'a> {
    notif: &'a Notification,
    icon: Option<Pixmap>,
    badge: Option<(String, f32)>,
    app_line: Option<String>,
    summary_lines: Vec<String>,
    body_lines: Vec<String>,
    actions: Vec<(String, String)>,
    top_block_h: f32,
    height: f32,
}

struct TextDraw<'a> {
    font: &'a FontArc,
    size: f32,
    scale_f: f32,
    color: Rgba,
}

pub struct Renderer {
    regular: FontArc,
    bold: FontArc,
    icons: IconLoader,
}

impl Renderer {
    pub fn new(icon_theme: &str) -> Result<Self, String> {
        let regular = load_font(REGULAR_FONT_CANDIDATES, "sans-serif")?;
        let bold = load_font(BOLD_FONT_CANDIDATES, "sans-serif:bold")
            .unwrap_or_else(|_| regular.clone());
        Ok(Self {
            regular,
            bold,
            icons: IconLoader::new(icon_theme),
        })
    }

    pub fn clear_icon_cache(&mut self) {
        self.icons.clear_cache();
    }

    pub fn render_stack(
        &mut self,
        notifications: &[Notification],
        config: &Config,
        scale: i32,
        hovered_action: Option<(u32, &str)>,
    ) -> Option<RenderOutput> {
        if notifications.is_empty() {
            return None;
        }

        let scale_i = scale.max(1);
        let scale_f = scale_i as f32;
        let logical_w = config.card_width as f32;
        let inner_w = (logical_w - config.padding * 2.0).max(80.0);

        let visible_count = notifications.len().min(config.max_visible.max(1));
        let overflow_count = notifications.len().saturating_sub(visible_count);
        let mut prepared = Vec::with_capacity(visible_count);

        for notif in &notifications[..visible_count] {
            prepared.push(self.prepare_card(notif, inner_w, config, scale_i));
        }

        let mut total_h = 0.0_f32;
        for (idx, card) in prepared.iter().enumerate() {
            if idx > 0 {
                total_h += config.card_gap;
            }
            total_h += card.height;
        }
        if overflow_count > 0 {
            total_h += config.card_gap + OVERFLOW_PILL_HEIGHT;
        }

        let logical_height = total_h.ceil().max(1.0) as u32;
        let phys_w = config.card_width * (scale_i as u32);
        let phys_h = logical_height * (scale_i as u32);

        let mut pixmap = Pixmap::new(phys_w, phys_h)?;
        let transform = Transform::from_scale(scale_f, scale_f);
        let mut cards = Vec::with_capacity(prepared.len());
        let mut cursor_y = 0.0_f32;

        for card in &prepared {
            let action_rects = self.draw_card(
                &mut pixmap,
                card,
                cursor_y,
                config,
                scale_f,
                transform,
                hovered_action,
            );
            cards.push(CardRect {
                id: card.notif.id,
                y_start: cursor_y,
                y_end: cursor_y + card.height,
                actions: action_rects,
            });
            cursor_y += card.height + config.card_gap;
        }

        if overflow_count > 0 {
            self.draw_overflow_pill(
                &mut pixmap,
                overflow_count,
                cursor_y,
                config,
                scale_f,
                transform,
            );
        }

        Some(RenderOutput {
            pixmap,
            logical_width: config.card_width,
            logical_height,
            cards,
        })
    }

    fn prepare_card<'a>(
        &mut self,
        notif: &'a Notification,
        inner_w: f32,
        config: &Config,
        scale_i: i32,
    ) -> PreparedCard<'a> {
        let icon_phys = config.icon_size * (scale_i as u32);
        let icon = self.icons.resolve_for(
            notif,
            &config.icon_theme,
            icon_phys,
            8.0 * (scale_i as f32),
        );

        let icon_logical = config.icon_size as f32;
        let text_w = if icon.is_some() {
            (inner_w - icon_logical - ICON_GAP).max(80.0)
        } else {
            inner_w
        };

        let badge_text = match (notif.count > 1, notif.progress) {
            (true, Some(pct)) => Some(format!("×{} · {pct}%", notif.count)),
            (true, None) => Some(format!("×{}", notif.count)),
            (false, Some(pct)) => Some(format!("{pct}%")),
            (false, None) => None,
        };
        let badge = badge_text.map(|text| {
            let w = (measure_text(&self.bold, 10.5, &text) + 12.0).ceil();
            (text, w)
        });
        let badge_reserve = badge.as_ref().map_or(0.0, |(_, w)| w + 8.0);

        let app_clean = notif.app_name.trim();
        let summary_clean = strip_markup(notif.summary.trim());
        let body_clean = strip_markup(notif.body.trim());

        let app_line = if !app_clean.is_empty() && app_clean != summary_clean {
            let avail = (text_w - badge_reserve).max(40.0);
            Some(truncate_single_line(&self.regular, 11.0, app_clean, avail))
        } else {
            None
        };

        let summary_text = if summary_clean.is_empty() {
            if app_clean.is_empty() {
                "Bildirim".to_string()
            } else {
                app_clean.to_string()
            }
        } else {
            summary_clean
        };
        let summary_w = if app_line.is_none() {
            (text_w - badge_reserve).max(60.0)
        } else {
            text_w
        };
        let summary_lines = wrap_text(&self.bold, 13.5, &summary_text, summary_w, 2);

        let body_lines = if body_clean.is_empty() {
            Vec::new()
        } else {
            wrap_text(&self.regular, 12.5, &body_clean, text_w, 3)
        };

        let mut text_h = 0.0_f32;
        if app_line.is_some() {
            text_h += 17.0;
        }
        text_h += (summary_lines.len() as f32) * 18.0;
        if !body_lines.is_empty() {
            text_h += 4.0 + (body_lines.len() as f32) * 16.5;
        }

        let top_block_h = if icon.is_some() {
            text_h.max(icon_logical)
        } else {
            text_h
        };

        let actions: Vec<(String, String)> = notif
            .button_actions()
            .into_iter()
            .map(|(k, l)| (k.to_string(), strip_markup(l)))
            .collect();

        let mut h = config.padding * 2.0 + top_block_h;
        if notif.progress.is_some() {
            h += 8.0 + 6.0;
        }
        if !actions.is_empty() {
            h += ACTION_ROW_GAP + ACTION_BTN_HEIGHT;
        }

        PreparedCard {
            notif,
            icon,
            badge,
            app_line,
            summary_lines,
            body_lines,
            actions,
            top_block_h,
            height: h.ceil(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_card(
        &self,
        pixmap: &mut Pixmap,
        card: &PreparedCard<'_>,
        top_y: f32,
        config: &Config,
        scale_f: f32,
        transform: Transform,
        hovered_action: Option<(u32, &str)>,
    ) -> Vec<ActionRect> {
        let w = config.card_width as f32;
        let h = card.height;

        let bg_color = card.notif.background_override.unwrap_or(config.background);
        if let Some(bg_path) = rounded_rect_path(0.0, top_y, w, h, config.border_radius) {
            let mut paint = Paint::default();
            paint.set_color(bg_color.to_skia());
            paint.anti_alias = true;
            pixmap.fill_path(&bg_path, &paint, FillRule::Winding, transform, None);
        }

        let border_color = card
            .notif
            .border_override
            .unwrap_or(match card.notif.urgency {
                Urgency::Low => config.border_low,
                Urgency::Normal => config.border_normal,
                Urgency::Critical => config.border_critical,
            });
        if let Some(border_path) = rounded_rect_path(
            0.5,
            top_y + 0.5,
            w - 1.0,
            h - 1.0,
            (config.border_radius - 0.5).max(0.0),
        ) {
            let mut paint = Paint::default();
            paint.set_color(border_color.to_skia());
            paint.anti_alias = true;
            let stroke = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(&border_path, &paint, &stroke, transform, None);
        }

        let left_x = config.padding;
        let content_top = top_y + config.padding;
        let text_x = if let Some(icon_px) = &card.icon {
            let ix = (left_x * scale_f).round() as i32;
            let iy = (content_top * scale_f).round() as i32;
            pixmap.draw_pixmap(
                ix,
                iy,
                icon_px.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            left_x + (config.icon_size as f32) + ICON_GAP
        } else {
            left_x
        };

        if let Some((badge_text, badge_w)) = &card.badge {
            let badge_h = 18.0;
            let bx = w - config.padding - badge_w;
            let by = content_top - 2.0;

            if let Some(pill) = rounded_rect_path(bx, by, *badge_w, badge_h, 9.0) {
                let mut paint = Paint::default();
                paint.set_color(config.surface_secondary.to_skia());
                paint.anti_alias = true;
                pixmap.fill_path(&pill, &paint, FillRule::Winding, transform, None);
            }

            let tw = measure_text(&self.bold, 10.5, badge_text);
            let tx = bx + ((badge_w - tw) * 0.5).max(4.0);
            draw_text(
                pixmap,
                &TextDraw {
                    font: &self.bold,
                    size: 10.5,
                    scale_f,
                    color: config.accent,
                },
                tx,
                by + 3.5,
                badge_text,
            );
        }

        let mut text_y = content_top;
        if let Some(app_line) = &card.app_line {
            draw_text(
                pixmap,
                &TextDraw {
                    font: &self.regular,
                    size: 11.0,
                    scale_f,
                    color: config.text_secondary,
                },
                text_x,
                text_y,
                app_line,
            );
            text_y += 17.0;
        }

        for line in &card.summary_lines {
            draw_text(
                pixmap,
                &TextDraw {
                    font: &self.bold,
                    size: 13.5,
                    scale_f,
                    color: config.text_primary,
                },
                text_x,
                text_y,
                line,
            );
            text_y += 18.0;
        }

        if !card.body_lines.is_empty() {
            text_y += 4.0;
            for line in &card.body_lines {
                draw_text(
                    pixmap,
                    &TextDraw {
                        font: &self.regular,
                        size: 12.5,
                        scale_f,
                        color: config.text_secondary,
                    },
                    text_x,
                    text_y,
                    line,
                );
                text_y += 16.5;
            }
        }

        let mut cursor_y = content_top + card.top_block_h;
        let inner_w = w - config.padding * 2.0;

        if let Some(pct) = card.notif.progress {
            cursor_y += 8.0;
            let bar_h = 6.0;
            let bar_r = 3.0;

            if let Some(track) = rounded_rect_path(left_x, cursor_y, inner_w, bar_h, bar_r) {
                let mut paint = Paint::default();
                paint.set_color(config.surface_secondary.to_skia());
                paint.anti_alias = true;
                pixmap.fill_path(&track, &paint, FillRule::Winding, transform, None);
            }

            let fill_w = (inner_w * (f32::from(pct) / 100.0)).clamp(0.0, inner_w);
            if fill_w > 1.0
                && let Some(fill) =
                    rounded_rect_path(left_x, cursor_y, fill_w, bar_h, bar_r.min(fill_w / 2.0))
            {
                let mut paint = Paint::default();
                paint.set_color(config.accent.to_skia());
                paint.anti_alias = true;
                pixmap.fill_path(&fill, &paint, FillRule::Winding, transform, None);
            }
            cursor_y += bar_h;
        }

        let mut action_rects = Vec::with_capacity(card.actions.len());
        if !card.actions.is_empty() {
            cursor_y += ACTION_ROW_GAP;
            let count = card.actions.len() as f32;
            let total_gaps = ACTION_BTN_GAP * (count - 1.0);
            let btn_w = ((inner_w - total_gaps) / count).max(40.0);

            for (idx, (key, label)) in card.actions.iter().enumerate() {
                let bx = left_x + (idx as f32) * (btn_w + ACTION_BTN_GAP);
                let by = cursor_y;
                let is_hovered =
                    hovered_action.is_some_and(|(cid, akey)| cid == card.notif.id && akey == key);

                if let Some(btn_path) = rounded_rect_path(bx, by, btn_w, ACTION_BTN_HEIGHT, 8.0) {
                    let mut fill_paint = Paint::default();
                    fill_paint.set_color(config.surface_secondary.to_skia());
                    fill_paint.anti_alias = true;
                    pixmap.fill_path(&btn_path, &fill_paint, FillRule::Winding, transform, None);
                }

                if let Some(btn_border) =
                    rounded_rect_path(bx + 0.5, by + 0.5, btn_w - 1.0, ACTION_BTN_HEIGHT - 1.0, 7.5)
                {
                    let mut stroke_paint = Paint::default();
                    stroke_paint.set_color(
                        if is_hovered {
                            config.accent
                        } else {
                            config.border_low
                        }
                        .to_skia(),
                    );
                    stroke_paint.anti_alias = true;
                    let stroke = Stroke {
                        width: 1.0,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &btn_border,
                        &stroke_paint,
                        &stroke,
                        transform,
                        None,
                    );
                }

                let btn_text_max = (btn_w - 12.0).max(20.0);
                let shown = truncate_single_line(&self.regular, 11.5, label, btn_text_max);
                let text_w = measure_text(&self.regular, 11.5, &shown);
                let tx = bx + ((btn_w - text_w) * 0.5).max(6.0);
                let ty = by + 6.5;
                draw_text(
                    pixmap,
                    &TextDraw {
                        font: &self.regular,
                        size: 11.5,
                        scale_f,
                        color: if is_hovered {
                            config.accent
                        } else {
                            config.text_primary
                        },
                    },
                    tx,
                    ty,
                    &shown,
                );

                action_rects.push(ActionRect {
                    key: key.clone(),
                    x_start: bx,
                    x_end: bx + btn_w,
                    y_start: by,
                    y_end: by + ACTION_BTN_HEIGHT,
                });
            }
        }

        action_rects
    }

    fn draw_overflow_pill(
        &self,
        pixmap: &mut Pixmap,
        overflow_count: usize,
        top_y: f32,
        config: &Config,
        scale_f: f32,
        transform: Transform,
    ) {
        let w = config.card_width as f32;
        let h = OVERFLOW_PILL_HEIGHT;
        let r = 10.0;

        if let Some(bg) = rounded_rect_path(0.0, top_y, w, h, r) {
            let mut paint = Paint::default();
            paint.set_color(config.background.to_skia());
            paint.anti_alias = true;
            pixmap.fill_path(&bg, &paint, FillRule::Winding, transform, None);
        }

        if let Some(border) = rounded_rect_path(0.5, top_y + 0.5, w - 1.0, h - 1.0, r - 0.5) {
            let mut paint = Paint::default();
            paint.set_color(config.border_low.to_skia());
            paint.anti_alias = true;
            let stroke = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(&border, &paint, &stroke, transform, None);
        }

        let label = format!("+{overflow_count} bildirim daha");
        let tw = measure_text(&self.regular, 11.5, &label);
        let tx = ((w - tw) * 0.5).max(config.padding);
        draw_text(
            pixmap,
            &TextDraw {
                font: &self.regular,
                size: 11.5,
                scale_f,
                color: config.text_secondary,
            },
            tx,
            top_y + 6.5,
            &label,
        );
    }
}

fn load_font(candidates: &[&str], fc_query: &str) -> Result<FontArc, String> {
    for path in candidates {
        if Path::new(path).exists()
            && let Ok(bytes) = fs::read(path)
            && let Ok(font) = FontArc::try_from_vec(bytes)
        {
            return Ok(font);
        }
    }

    if let Ok(output) = Command::new("fc-match")
        .args(["-f", "%{file}", fc_query])
        .output()
        && output.status.success()
    {
        let matched = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !matched.is_empty()
            && let Ok(bytes) = fs::read(&matched)
            && let Ok(font) = FontArc::try_from_vec(bytes)
        {
            return Ok(font);
        }
    }

    Err(format!("Sistem sans-serif fontu bulunamadı ({fc_query})"))
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<SkiaPath> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();

    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(
        x + w,
        y + h - r + k,
        x + w - r + k,
        y + h,
        x + w - r,
        y + h,
    );
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();

    pb.finish()
}

fn measure_text(font: &FontArc, size: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size));
    let mut width = 0.0_f32;
    let mut prev = None;
    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(p) = prev {
            width += scaled.kern(p, id);
        }
        width += scaled.h_advance(id);
        prev = Some(id);
    }
    width
}

fn truncate_single_line(font: &FontArc, size: f32, text: &str, max_width: f32) -> String {
    if measure_text(font, size, text) <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        probe.push('…');
        if measure_text(font, size, &probe) > max_width {
            break;
        }
        out.push(ch);
    }
    out = out.trim_end().to_string();
    out.push('…');
    out
}

fn wrap_text(
    font: &FontArc,
    size: f32,
    text: &str,
    max_width: f32,
    max_lines: usize,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut overflowed = false;

    for raw_para in text.lines() {
        let para = raw_para.trim();
        if para.is_empty() {
            continue;
        }
        if lines.len() >= max_lines {
            overflowed = true;
            break;
        }

        let mut current = String::new();
        for word in para.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };

            if measure_text(font, size, &candidate) <= max_width {
                current = candidate;
            } else {
                if !current.is_empty() {
                    if lines.len() + 1 >= max_lines {
                        let truncated = truncate_single_line(
                            font,
                            size,
                            &format!("{current} {word}"),
                            max_width,
                        );
                        lines.push(truncated);
                        return lines;
                    }
                    lines.push(current);
                }

                if measure_text(font, size, word) > max_width {
                    let mut chunk = String::new();
                    for ch in word.chars() {
                        let mut probe = chunk.clone();
                        probe.push(ch);
                        if measure_text(font, size, &probe) > max_width && !chunk.is_empty() {
                            if lines.len() + 1 >= max_lines {
                                lines.push(truncate_single_line(font, size, word, max_width));
                                return lines;
                            }
                            lines.push(chunk);
                            chunk = String::new();
                        }
                        chunk.push(ch);
                    }
                    current = chunk;
                } else {
                    current = word.to_string();
                }
            }
        }

        if !current.is_empty() {
            if lines.len() >= max_lines {
                overflowed = true;
                break;
            }
            lines.push(current);
        }
    }

    if overflowed && let Some(last) = lines.last_mut() {
        *last = truncate_single_line(font, size, &format!("{last}…"), max_width);
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn draw_text(
    pixmap: &mut Pixmap,
    style: &TextDraw<'_>,
    logical_x: f32,
    logical_y: f32,
    text: &str,
) {
    let scaled = style.font.as_scaled(PxScale::from(style.size * style.scale_f));
    let mut cursor_x = logical_x * style.scale_f;
    let baseline_y = logical_y * style.scale_f + scaled.ascent();
    let img_w = pixmap.width() as i32;
    let img_h = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let color = style.color;
    let mut prev = None;

    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(p) = prev {
            cursor_x += scaled.kern(p, id);
        }
        let glyph = id.with_scale_and_position(scaled.scale(), point(cursor_x, baseline_y));
        cursor_x += scaled.h_advance(id);
        prev = Some(id);

        if let Some(outlined) = style.font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            let base_x = bounds.min.x.floor() as i32;
            let base_y = bounds.min.y.floor() as i32;

            outlined.draw(|gx, gy, cov| {
                let px = base_x + gx as i32;
                let py = base_y + gy as i32;
                if px < 0 || py < 0 || px >= img_w || py >= img_h {
                    return;
                }
                let src_a = (f32::from(color.3) / 255.0) * cov;
                if src_a <= 0.002 {
                    return;
                }
                let inv_a = 1.0 - src_a;
                let idx = ((py * img_w + px) * 4) as usize;
                let dst_r = f32::from(data[idx]);
                let dst_g = f32::from(data[idx + 1]);
                let dst_b = f32::from(data[idx + 2]);
                let dst_a = f32::from(data[idx + 3]);

                data[idx] =
                    (f32::from(color.0) * src_a + dst_r * inv_a).round().clamp(0.0, 255.0) as u8;
                data[idx + 1] =
                    (f32::from(color.1) * src_a + dst_g * inv_a).round().clamp(0.0, 255.0) as u8;
                data[idx + 2] =
                    (f32::from(color.2) * src_a + dst_b * inv_a).round().clamp(0.0, 255.0) as u8;
                data[idx + 3] =
                    (255.0 * src_a + dst_a * inv_a).round().clamp(0.0, 255.0) as u8;
            });
        }
    }
}

fn strip_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_stripping_preserves_turkish() {
        let raw = "<b>Güncelleme</b> &amp; <i>ğüşiöçĞÜŞİÖÇ</i>";
        assert_eq!(strip_markup(raw), "Güncelleme & ğüşiöçĞÜŞİÖÇ");
    }
}
