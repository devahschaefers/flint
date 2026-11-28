//! Text selection, copy and pointer hover over a laid-out message.
//!
//! The app runs one selection across the whole window (a drag can start in
//! one message and end in another), so a message is asked for a selection
//! between two points of its own, or between a point and its start or end
//! when the selection runs past it. It answers with the rectangles to
//! highlight and the text to copy, both from Blitz's layout: the same
//! Parley lines the text was painted from.
//!
//! Points are CSS pixels from the top-left of the painted body. A point
//! that misses text (a margin, the gap between paragraphs, past the last
//! line) lands on the nearest text, as in a browser.

use crate::{audit, MailDocument};
use blitz_dom::{BaseDocument, Node, NodeId};
use parley::{Affinity, Cursor, Selection};

/// A rectangle in CSS pixels from the top-left of the painted body
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

/// One end of a selection
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    /// Before the first character of the message
    Start,
    /// After the last character of the message
    End,
    /// The text position nearest a point
    At(f32, f32),
}

/// What a double or triple click selects
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Word,
    /// The text between line breaks or block edges
    Paragraph,
}

/// A selection as shown and as copied
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selected {
    /// Highlight rectangles, one or more per selected line
    pub rects: Vec<Rect>,
    /// The selected text: lines of different blocks end in a newline
    pub text: String,
}

/// What lies under the pointer
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hover {
    /// The link's target, as written
    pub link: Option<String>,
    /// Over selectable text
    pub text: bool,
}

/// A run of text laid out as one inline formatting context (a paragraph,
/// a table cell's text) and where its text is drawn from
struct Flow {
    id: NodeId,
    /// The origin Parley's lines are measured from (CSS px)
    x: f32,
    y: f32,
    /// The box its lines occupy (CSS px)
    bounds: Rect,
}

impl MailDocument {
    /// Every laid-out line of visible text, for telling text from blank space
    pub fn text_lines(&self) -> Vec<Rect> {
        let doc: &BaseDocument = &self.doc;
        let mut out = Vec::new();
        for flow in flows(doc) {
            let Some(node) = doc.get_node(flow.id) else { continue };
            let Some(text) = text_layout(node) else { continue };
            let scale = text.layout.scale().max(f32::EPSILON);
            for line in text.layout.lines() {
                let m = line.metrics();
                if m.advance <= 0.0 {
                    continue;
                }
                out.push(Rect {
                    x: flow.x + m.offset / scale,
                    y: flow.y + m.block_min_coord / scale,
                    width: m.advance / scale,
                    height: (m.block_max_coord - m.block_min_coord) / scale,
                });
            }
        }
        out
    }

    /// Select from one edge to another (in either order)
    pub fn select(&mut self, from: Edge, to: Edge) -> Selected {
        let (Some(anchor), Some(focus)) = (self.caret(from), self.caret(to)) else {
            return Selected::default();
        };
        self.selected(anchor, focus)
    }

    /// Select the word or paragraph at a point
    pub fn select_unit(&mut self, x: f32, y: f32, unit: Unit) -> Selected {
        let doc: &BaseDocument = &self.doc;
        let Some(flow) = flow_at(doc, x, y) else { return Selected::default() };
        let Some(node) = doc.get_node(flow.id) else { return Selected::default() };
        let Some(text) = text_layout(node) else { return Selected::default() };
        let (lx, ly) = (x - flow.x, y - flow.y);
        let range = match unit {
            Unit::Word => {
                let scale = text.layout.scale();
                Selection::word_from_point(&text.layout, lx * scale, ly * scale).text_range()
            }
            Unit::Paragraph => {
                let at = node.text_offset_at_point(lx, ly + text.block_offset).unwrap_or(0);
                let start = text.text[..at].rfind('\n').map_or(0, |i| i + 1);
                let end = text.text[at..].find('\n').map_or(text.text.len(), |i| at + i);
                start..end
            }
        };
        if range.is_empty() {
            return Selected::default();
        }
        self.selected((flow.id, range.start), (flow.id, range.end))
    }

    /// The link and text under a point
    pub fn hover(&self, x: f32, y: f32) -> Hover {
        let doc: &BaseDocument = &self.doc;
        Hover { link: self.link_at(x, y), text: doc.find_text_position(x, y).is_some() }
    }

    /// The text position an edge stands for
    fn caret(&self, edge: Edge) -> Option<(NodeId, usize)> {
        let doc: &BaseDocument = &self.doc;
        let len = |id: NodeId| doc.get_node(id).and_then(text_layout).map_or(0, |t| t.text.len());
        match edge {
            Edge::Start => flows(doc).first().map(|f| (f.id, 0)),
            Edge::End => flows(doc).last().map(|f| (f.id, len(f.id))),
            Edge::At(x, y) => caret_at(doc, x, y),
        }
    }

    fn selected(&mut self, anchor: (NodeId, usize), focus: (NodeId, usize)) -> Selected {
        let doc: &mut BaseDocument = &mut self.doc;
        doc.set_text_selection(anchor.0, anchor.1, focus.0, focus.1);
        let ranges = doc.get_text_selection_ranges();
        // Painting is the app's; a later paint of this document shows none
        doc.clear_text_selection();
        let doc: &BaseDocument = doc;

        let mut out = Selected::default();
        let mut last_row: Option<Rect> = None;
        for (id, start, end) in ranges {
            let Some(node) = doc.get_node(id) else { continue };
            let Some(text) = text_layout(node) else { continue };
            if start >= end || end > text.text.len() || !visible(doc, node) {
                continue;
            }
            let (ox, oy) = text_origin(node);
            let scale = text.layout.scale().max(f32::EPSILON);
            let mut row: Option<Rect> = None;
            let selection = Selection::new(
                Cursor::from_byte_index(&text.layout, start, Affinity::Downstream),
                Cursor::from_byte_index(&text.layout, end, Affinity::Downstream),
            );
            selection.geometry_with(&text.layout, |bb, _| {
                let rect = Rect {
                    x: ox + bb.x0 as f32 / scale,
                    y: oy + bb.y0 as f32 / scale,
                    width: (bb.x1 - bb.x0) as f32 / scale,
                    height: (bb.y1 - bb.y0) as f32 / scale,
                };
                row.get_or_insert(rect);
                out.rects.push(rect);
            });
            // Blocks one after another go on lines of their own; boxes side
            // by side (table cells, inline blocks) on one
            if let (Some(prev), Some(first)) = (last_row, row) {
                let same_row = first.y < prev.bottom() && prev.y < first.bottom();
                out.text.push(if same_row { '\t' } else { '\n' });
            }
            last_row = out.rects.last().copied().or(last_row);
            let piece = &text.text[start..end];
            out.text.extend(piece.char_indices().filter(|&(i, _)| !text.is_inline_box_char(start + i)).map(|(_, c)| c));
        }
        out
    }
}

fn text_layout(node: &Node) -> Option<&blitz_dom::node::TextLayout> {
    node.element_data()?.inline_layout_data.as_deref()
}

/// Where a flow's Parley coordinates start: its content box, plus the
/// sub-pixel offset and line offset paint uses
fn text_origin(node: &Node) -> (f32, f32) {
    let abs = node.absolute_position(0.0, 0.0);
    let l = node.final_layout();
    let (sx, sy, block) = text_layout(node).map_or((0.0, 0.0, 0.0), |t| (t.content_box_subpixel_offset.x, t.content_box_subpixel_offset.y, t.block_offset));
    (abs.x + l.border.left + l.padding.left + sx, abs.y + l.border.top + l.padding.top + sy + block)
}

/// The visible flows with text, in document order
fn flows(doc: &BaseDocument) -> Vec<Flow> {
    let mut out = Vec::new();
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else { continue };
        if let Some(el) = node.element_data() {
            if matches!(&*el.name.local, "head" | "style" | "script" | "title" | "template") {
                continue;
            }
        }
        {
            let layout_children = node.layout_children.borrow();
            let children = layout_children.as_deref().unwrap_or(&node.children);
            stack.extend(children.iter().rev().copied());
        }
        if !node.flags.is_inline_root() {
            continue;
        }
        let Some(text) = text_layout(node) else { continue };
        if text.text.trim().is_empty() || !visible(doc, node) {
            continue;
        }
        let (x, y) = text_origin(node);
        let scale = text.layout.scale().max(f32::EPSILON);
        let lines = text.layout.lines().map(|l| *l.metrics());
        let (mut top, mut bottom, mut left, mut right) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for m in lines {
            top = top.min(m.block_min_coord);
            bottom = bottom.max(m.block_max_coord);
            left = left.min(m.offset);
            right = right.max(m.offset + m.advance);
        }
        if top > bottom {
            continue;
        }
        let content_width = node.final_layout().content_box_width();
        let bounds = Rect {
            x: x + (left / scale).min(0.0),
            y: y + top / scale,
            width: (right / scale).max(content_width),
            height: (bottom - top) / scale,
        };
        out.push(Flow { id, x, y, bounds });
    }
    out
}

/// Shown: not hidden, transparent, or clipped to nothing
fn visible(doc: &BaseDocument, node: &Node) -> bool {
    let mut styled = Some(node);
    while let Some(n) = styled {
        if n.primary_styles().is_some() {
            return audit::box_shown(doc, n);
        }
        styled = n.parent.and_then(|p| doc.get_node(p));
    }
    false
}

/// The flow under a point, if the point is on one
fn flow_at(doc: &BaseDocument, x: f32, y: f32) -> Option<Flow> {
    let hit = doc.hit(x, y)?;
    let root = doc.get_node(hit.node_id)?.inline_root_ancestor()?;
    let (ox, oy) = text_origin(root);
    Some(Flow { id: root.id, x: ox, y: oy, bounds: Rect::default() })
}

/// The text position nearest a point: in the text under it, else on the
/// line level with it, else at the end of the text above it
fn caret_at(doc: &BaseDocument, x: f32, y: f32) -> Option<(NodeId, usize)> {
    if let Some(flow) = flow_at(doc, x, y) {
        let node = doc.get_node(flow.id)?;
        let block = text_layout(node).map_or(0.0, |t| t.block_offset);
        if let Some(at) = node.text_offset_at_point(x - flow.x, y - flow.y + block) {
            return Some((flow.id, at));
        }
    }
    let flows = flows(doc);
    let len = |id: NodeId| doc.get_node(id).and_then(text_layout).map_or(0, |t| t.text.len());
    let level = flows
        .iter()
        .filter(|f| y >= f.bounds.y && y < f.bounds.bottom())
        .min_by(|a, b| distance_x(&a.bounds, x).total_cmp(&distance_x(&b.bounds, x)));
    if let Some(flow) = level {
        let node = doc.get_node(flow.id)?;
        let block = text_layout(node).map_or(0.0, |t| t.block_offset);
        let lx = x.clamp(flow.bounds.x, flow.bounds.x + flow.bounds.width) - flow.x;
        if let Some(at) = node.text_offset_at_point(lx, y - flow.y + block) {
            return Some((flow.id, at));
        }
    }
    let above = flows
        .iter()
        .filter(|f| f.bounds.bottom() <= y)
        .max_by(|a, b| a.bounds.bottom().total_cmp(&b.bounds.bottom()));
    match above {
        Some(flow) => Some((flow.id, len(flow.id))),
        None => flows.first().map(|f| (f.id, 0)),
    }
}

fn distance_x(r: &Rect, x: f32) -> f32 {
    if x < r.x {
        r.x - x
    } else if x > r.x + r.width {
        x - r.x - r.width
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use crate::{Appearance, MailDocument, RenderOptions};

    use super::*;

    fn doc(html: &str) -> MailDocument {
        let opts = RenderOptions { width: 400.0, scale: 2.0, fetch: None, appearance: Appearance::Original };
        MailDocument::new(html, &opts).unwrap()
    }

    const TWO_PARAGRAPHS: &str = "<body style='margin:0;font:16px/20px sans-serif'><p style='margin:0'>alpha beta gamma</p><p style='margin:10px 0 0'>delta epsilon</p></body>";

    #[test]
    fn selects_across_paragraphs_with_a_newline() {
        let mut d = doc(TWO_PARAGRAPHS);
        let all = d.select(Edge::Start, Edge::End);
        assert_eq!(all.text, "alpha beta gamma\ndelta epsilon");
        assert_eq!(all.rects.len(), 2);
        assert!(all.rects[0].y < 5.0 && all.rects[1].y >= 28.0, "{:?}", all.rects);

        // From inside the first word to the middle of the second line, either way round
        let part = d.select(Edge::At(30.0, 10.0), Edge::At(5.0, 40.0));
        assert!(part.text.starts_with("ha beta gamma\n") || part.text.starts_with("a beta gamma\n"), "{:?}", part.text);
        assert_eq!(d.select(Edge::At(5.0, 40.0), Edge::At(30.0, 10.0)).text, part.text);
    }

    #[test]
    fn points_off_the_text_land_on_the_nearest_text() {
        let mut d = doc(TWO_PARAGRAPHS);
        // In the gap between the paragraphs: the end of the first
        let gap = d.select(Edge::Start, Edge::At(5.0, 25.0));
        assert_eq!(gap.text, "alpha beta gamma");
        // Past the right edge of the first line: its end
        assert_eq!(d.select(Edge::Start, Edge::At(390.0, 10.0)).text, "alpha beta gamma");
        // Below everything: the end of the message
        assert_eq!(d.select(Edge::At(1.0, 1.0), Edge::At(5.0, 500.0)).text, "alpha beta gamma\ndelta epsilon");
    }

    #[test]
    fn double_and_triple_click_units() {
        let mut d = doc("<body style='margin:0;font:16px/20px sans-serif'><div>one two<br>three four</div></body>");
        let word = d.select_unit(45.0, 10.0, Unit::Word);
        assert_eq!(word.text.trim(), "two");
        assert_eq!(d.select_unit(45.0, 30.0, Unit::Paragraph).text, "three four");
    }

    #[test]
    fn table_cells_side_by_side_copy_with_a_tab() {
        let mut d = doc("<body style='margin:0;font:16px/20px sans-serif'><table><tr><td>left</td><td>right</td></tr></table></body>");
        assert_eq!(d.select(Edge::Start, Edge::End).text, "left\tright");
    }

    #[test]
    fn hover_finds_links_and_text() {
        let d = doc("<body style='margin:0;font:16px/20px sans-serif'><p style='margin:0'><a href='https://x.example/'>link</a> text</p><div style='height:50px'></div></body>");
        let over_link = d.hover(5.0, 10.0);
        assert_eq!(over_link.link.as_deref(), Some("https://x.example/"));
        assert!(over_link.text);
        let blank = d.hover(5.0, 45.0);
        assert_eq!(blank, Hover::default());
    }

    /// The rectangles sit where Blitz itself paints a selection, through
    /// padding, borders, centring and a block offset
    #[test]
    fn rects_match_blitz_painted_selection() {
        let html = "<body style='margin:0;font:16px/30px sans-serif;background:#fff'><table align=center style='border:3px solid #000' cellpadding=17><tr><td>alpha beta<br>gamma</td></tr></table><div style='padding:9px 0 0 23px'>delta</div></body>";
        let mut d = doc(html);
        let mine = d.select(Edge::Start, Edge::End);
        assert_eq!(mine.text, "alpha beta\ngamma\ndelta");
        // Blitz paints the same selection in its highlight colour
        let (anchor, focus) = (d.caret(Edge::Start).unwrap(), d.caret(Edge::End).unwrap());
        let base: &mut BaseDocument = &mut d.doc;
        base.set_text_selection(anchor.0, anchor.1, focus.0, focus.1);
        let painted = d.paint();
        let (w, h) = (painted.pixel_width as usize, painted.pixel_height as usize);
        let highlighted = |x: usize, y: usize| painted.rgba[(y * w + x) * 4..][..3] == [180, 213, 255];
        let mut painted_box: Option<(usize, usize, usize, usize)> = None;
        for y in 0..h {
            for x in 0..w {
                if highlighted(x, y) {
                    let b = painted_box.get_or_insert((x, y, x, y));
                    *b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
                }
            }
        }
        let (x0, y0, x1, y1) = painted_box.expect("Blitz painted a selection");
        let scale = 2.0;
        let left = mine.rects.iter().map(|r| r.x).fold(f32::MAX, f32::min) * scale;
        let top = mine.rects.iter().map(|r| r.y).fold(f32::MAX, f32::min) * scale;
        let right = mine.rects.iter().map(|r| r.x + r.width).fold(f32::MIN, f32::max) * scale;
        let bottom = mine.rects.iter().map(|r| r.bottom()).fold(f32::MIN, f32::max) * scale;
        let close = |a: f32, b: usize| (a - b as f32).abs() <= 2.0;
        assert!(close(left, x0) && close(top, y0) && close(right, x1 + 1) && close(bottom, y1 + 1), "mine {left},{top}..{right},{bottom}; painted {x0},{y0}..{x1},{y1}");
    }

    #[test]
    fn hidden_text_is_not_selected() {
        let mut d = doc("<body style='margin:0;font:16px/20px sans-serif'><div style='display:none'>preheader</div><div style='max-height:0;overflow:hidden'>hidden</div><p>shown</p></body>");
        assert_eq!(d.select(Edge::Start, Edge::End).text, "shown");
        assert_eq!(d.text_lines().len(), 1);
    }
}
