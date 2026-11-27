//! Checks on a laid-out document: how much text it shows, and how much of
//! that text is hard to read against what is painted behind it.
//!
//! Text is judged from computed styles, not pixels: its color against the
//! background colors of its ancestors, composited over the ground the body is
//! shown on. Text over a background image or gradient is skipped (what is
//! behind it isn't known without the image).

use blitz_dom::{BaseDocument, Node, NodeId};
use style::color::{AbsoluteColor, ColorSpace};
use style::values::computed::Overflow;

/// Contrast below which text counts as hard to read (WCAG large-text minimum)
pub const MIN_CONTRAST: f32 = 3.0;

#[derive(Clone, Debug, Default)]
pub struct Audit {
    /// Non-whitespace characters of text that is rendered and not hidden
    pub visible_chars: usize,
    /// Of those, characters under [`MIN_CONTRAST`] against their background
    pub low_contrast_chars: usize,
    /// Visible characters over a background image or gradient (not judged)
    pub over_image_chars: usize,
    /// Lowest contrast seen, with the text and background colors (sRGB 0–255)
    pub worst: Option<Contrast>,
    /// Text runs under [`MIN_CONTRAST`], in document order: node id and contrast
    pub low_runs: Vec<(NodeId, Contrast)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Contrast {
    pub ratio: f32,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub chars: usize,
}

type Rgba = [f32; 4];

fn rgba(c: &AbsoluteColor) -> Rgba {
    let c = c.to_color_space(ColorSpace::Srgb);
    let [r, g, b, a] = *c.raw_components();
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), a.clamp(0.0, 1.0)]
}

/// `top` over an opaque `under`
fn over(top: Rgba, under: [f32; 3]) -> [f32; 3] {
    let a = top[3];
    [top[0] * a + under[0] * (1.0 - a), top[1] * a + under[1] * (1.0 - a), top[2] * a + under[2] * (1.0 - a)]
}

fn luminance(c: [f32; 3]) -> f32 {
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG contrast ratio between two opaque sRGB colors (1–21)
pub fn contrast_ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (la, lb) = (luminance(a) + 0.05, luminance(b) + 0.05);
    if la > lb {
        la / lb
    } else {
        lb / la
    }
}

fn to_u8(c: [f32; 3]) -> [u8; 3] {
    c.map(|v| (v * 255.0).round() as u8)
}

/// What sits behind an element's content
enum Behind {
    /// Background color layers, innermost first
    Colors(Vec<Rgba>),
    /// An image or gradient is painted somewhere behind
    Image,
}

pub(crate) fn audit(doc: &BaseDocument, ground: [u8; 3]) -> Audit {
    let ground = ground.map(|v| v as f32 / 255.0);
    let mut out = Audit::default();
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else { continue };
        if let Some(el) = node.element_data() {
            let name = &*el.name.local;
            if matches!(name, "head" | "style" | "script" | "title" | "template") {
                continue;
            }
        }
        stack.extend(node.children.iter().rev().copied());
        let Some(text) = node.text_data() else { continue };
        let chars = text.content.chars().filter(|c| !c.is_whitespace()).count();
        if chars == 0 {
            continue;
        }
        let Some(parent) = node.parent.and_then(|p| doc.get_node(p)) else { continue };
        if !shown(doc, parent) {
            continue;
        }
        out.visible_chars += chars;
        let Some(style) = parent.primary_styles() else { continue };
        let fg = rgba(&style.clone_color());
        let behind = match behind(doc, parent) {
            Behind::Image => {
                out.over_image_chars += chars;
                continue;
            }
            Behind::Colors(layers) => layers,
        };
        let bg = behind.iter().rev().fold(ground, |under, layer| over(*layer, under));
        let fg = over(fg, bg);
        let ratio = contrast_ratio(fg, bg);
        let c = Contrast { ratio, fg: to_u8(fg), bg: to_u8(bg), chars };
        if ratio < MIN_CONTRAST {
            out.low_contrast_chars += chars;
            out.low_runs.push((id, c));
        }
        if out.worst.is_none_or(|w| ratio < w.ratio) {
            out.worst = Some(c);
        }
    }
    out
}

/// Whether an element's text is rendered and could be seen: styled, displayed,
/// visible, not transparent, not tiny, and not inside a zero-size clip
fn shown(doc: &BaseDocument, el: &Node) -> bool {
    let Some(style) = el.primary_styles() else { return false };
    if style.clone_visibility() != style::computed_values::visibility::T::Visible {
        return false;
    }
    if style.clone_font_size().computed_size().px() < 4.0 {
        return false;
    }
    let mut node = Some(el);
    while let Some(n) = node {
        if let Some(s) = n.primary_styles() {
            if s.clone_display().is_none() || s.clone_opacity() < 0.1 {
                return false;
            }
            let clips = s.clone_overflow_x() != Overflow::Visible || s.clone_overflow_y() != Overflow::Visible;
            let size = n.final_layout().size;
            let is_box = n.element_data().is_some_and(|e| !matches!(&*e.name.local, "span" | "a" | "font" | "b" | "i" | "strong" | "em" | "u"));
            if is_box && clips && (size.width < 2.0 || size.height < 2.0) {
                return false;
            }
        } else if n.element_data().is_some() {
            return false;
        }
        node = n.parent.and_then(|p| doc.get_node(p));
    }
    true
}

fn behind(doc: &BaseDocument, el: &Node) -> Behind {
    let mut layers = Vec::new();
    let mut node = Some(el);
    while let Some(n) = node {
        if let Some(s) = n.primary_styles() {
            let bg = s.get_background();
            if bg.background_image.0.iter().any(|i| !matches!(i, style::values::computed::Image::None)) {
                return Behind::Image;
            }
            let color = rgba(&bg.background_color.resolve_to_absolute(&s.clone_color()));
            if color[3] > 0.0 {
                layers.push(color);
                if color[3] >= 1.0 {
                    break;
                }
            }
        }
        node = n.parent.and_then(|p| doc.get_node(p));
    }
    Behind::Colors(layers)
}
