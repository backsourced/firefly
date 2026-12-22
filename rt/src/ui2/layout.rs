//! Flexbox layout of a window's element tree with `taffy`; text is measured with the UI fonts.
//! Fixed-position elements are laid out against the window. After layout every node knows its
//! border box in window coordinates (scroll offsets and moving transitions applied).

use super::css::{Align, CStyle, Len, Overflow, Pos, WhiteSpace};
use super::dom::{Kind, Rect, Tree};
use super::text;
use std::collections::HashMap;
use taffy::prelude::*;

#[derive(Clone, Copy)]
enum Ctx {
    /// the text of a node (a text leaf, or the anonymous text box of a button/link)
    Text(u32),
    Input(u32),
    Image(u32),
}

fn dim(l: Len) -> Dimension {
    match l {
        Len::Auto => Dimension::auto(),
        Len::Px(v) => Dimension::length(v),
        Len::Pct(p) => Dimension::percent(p / 100.0),
    }
}

fn lp(l: Len) -> LengthPercentage {
    match l {
        Len::Pct(p) => LengthPercentage::percent(p / 100.0),
        Len::Px(v) => LengthPercentage::length(v),
        Len::Auto => LengthPercentage::length(0.0),
    }
}

fn lpa(l: Len) -> LengthPercentageAuto {
    match l {
        Len::Auto => LengthPercentageAuto::auto(),
        Len::Px(v) => LengthPercentageAuto::length(v),
        Len::Pct(p) => LengthPercentageAuto::percent(p / 100.0),
    }
}

fn align_items(a: Align) -> Option<AlignItems> {
    Some(match a {
        Align::Start => AlignItems::FlexStart,
        Align::End => AlignItems::FlexEnd,
        Align::Center => AlignItems::Center,
        Align::Stretch => AlignItems::Stretch,
        Align::Baseline => AlignItems::Baseline,
        _ => return None,
    })
}

fn justify(a: Align) -> Option<JustifyContent> {
    Some(match a {
        Align::Start => JustifyContent::FlexStart,
        Align::End => JustifyContent::FlexEnd,
        Align::Center => JustifyContent::Center,
        Align::Between => JustifyContent::SpaceBetween,
        Align::Around => JustifyContent::SpaceAround,
        Align::Evenly => JustifyContent::SpaceEvenly,
        Align::Stretch => JustifyContent::Stretch,
        _ => return None,
    })
}

fn overflow(o: Overflow) -> taffy::Overflow {
    match o {
        Overflow::Visible => taffy::Overflow::Visible,
        Overflow::Hidden => taffy::Overflow::Hidden,
        Overflow::Auto => taffy::Overflow::Scroll,
    }
}

fn to_taffy(s: &CStyle) -> Style {
    let mut t = Style::default();
    if s.display_none {
        t.display = Display::None;
        return t;
    }
    t.display = Display::Flex;
    t.flex_direction = if s.row && !s.block { FlexDirection::Row } else { FlexDirection::Column };
    t.flex_wrap = if s.wrap { FlexWrap::Wrap } else { FlexWrap::NoWrap };
    t.justify_content = justify(s.justify);
    t.align_items = align_items(s.align_items);
    t.align_self = align_items(s.align_self);
    t.align_content = match s.align_content {
        Align::Start => Some(AlignContent::FlexStart),
        Align::End => Some(AlignContent::FlexEnd),
        Align::Center => Some(AlignContent::Center),
        Align::Between => Some(AlignContent::SpaceBetween),
        Align::Stretch => Some(AlignContent::Stretch),
        _ => None,
    };
    t.gap = Size { width: LengthPercentage::length(s.col_gap), height: LengthPercentage::length(s.row_gap) };
    t.flex_grow = s.grow;
    t.flex_shrink = s.shrink;
    t.flex_basis = dim(s.basis);
    t.size = Size { width: dim(s.width), height: dim(s.height) };
    t.min_size = Size { width: dim(s.min_w), height: dim(s.min_h) };
    t.max_size = Size { width: dim(s.max_w), height: dim(s.max_h) };
    t.padding = taffy::Rect { top: lp(s.padding[0]), right: lp(s.padding[1]), bottom: lp(s.padding[2]), left: lp(s.padding[3]) };
    t.margin = taffy::Rect { top: lpa(s.margin[0]), right: lpa(s.margin[1]), bottom: lpa(s.margin[2]), left: lpa(s.margin[3]) };
    t.border = taffy::Rect {
        top: LengthPercentage::length(s.border_w[0]),
        right: LengthPercentage::length(s.border_w[1]),
        bottom: LengthPercentage::length(s.border_w[2]),
        left: LengthPercentage::length(s.border_w[3]),
    };
    t.position = match s.pos {
        Pos::Relative => Position::Relative,
        _ => Position::Absolute,
    };
    t.inset = taffy::Rect { top: lpa(s.inset[0]), right: lpa(s.inset[1]), bottom: lpa(s.inset[2]), left: lpa(s.inset[3]) };
    t.overflow = taffy::Point { x: overflow(s.overflow_x), y: overflow(s.overflow_y) };
    t.scrollbar_width = 0.0;
    t
}

/// Text of a node as shown (text-transform applied).
pub fn shown_text(n: &super::dom::Node) -> String {
    let t = if n.kind.editable() { n.value() } else { n.text() };
    if n.style.uppercase {
        t.to_uppercase()
    } else {
        t.to_string()
    }
}

pub fn node_font(s: &CStyle) -> u8 {
    text::font_of(s.bold, s.mono)
}

/// Lay out a node's text in at most `max_w` pixels.
pub fn text_layout(n: &super::dom::Node, max_w: Option<f32>) -> text::TextLayout {
    let s = &n.style;
    let lh = text::line_px(s.font_size, s.line_height);
    let ws = if s.ellipsis { WhiteSpace::NoWrap } else { s.white_space };
    let content = if n.kind == Kind::Input && n.prop("type") == "password" { "•".repeat(n.value().chars().count()) } else { shown_text(n) };
    text::layout(&content, node_font(s), s.font_size, lh, max_w, ws)
}

/// Size of an image file (cached by the painter's image store).
pub type ImageSize = dyn Fn(&str) -> Option<(f32, f32)>;

pub struct LayoutOut {
    pub text_boxes: HashMap<u32, Rect>,
}

/// Lay out the window whose root is `root` at `w`x`h` logical pixels.
pub fn layout(tree: &mut Tree, root: u32, w: f32, h: f32, now: f64, image_size: &ImageSize) -> LayoutOut {
    let mut ta: TaffyTree<Ctx> = TaffyTree::with_capacity(tree.nodes.len() + 8);
    let mut map: HashMap<u32, NodeId> = HashMap::new();
    let mut anon: HashMap<u32, NodeId> = HashMap::new();
    let mut fixed: Vec<NodeId> = Vec::new();
    let mut lparent: HashMap<u32, u32> = HashMap::new();
    // build bottom-up with an explicit stack (deep trees)
    let order = tree.preorder(root);
    for &id in order.iter().rev() {
        let n = &tree.nodes[&id];
        let mut st = to_taffy(&n.style);
        let has_text = !n.text().is_empty();
        let node = match n.kind {
            Kind::Text if n.children.is_empty() => ta.new_leaf_with_context(st, Ctx::Text(id)).unwrap(),
            Kind::Input | Kind::TextArea => ta.new_leaf_with_context(st, Ctx::Input(id)).unwrap(),
            Kind::Img => ta.new_leaf_with_context(st, Ctx::Image(id)).unwrap(),
            _ => {
                let mut kids: Vec<NodeId> = Vec::new();
                if has_text {
                    let ts = Style { flex_shrink: 1.0, ..Default::default() };
                    let a = ta.new_leaf_with_context(ts, Ctx::Text(id)).unwrap();
                    anon.insert(id, a);
                    kids.push(a);
                }
                for c in &n.children {
                    if let Some(cn) = map.get(c) {
                        if tree.nodes[c].style.pos == Pos::Fixed && !tree.nodes[c].style.display_none {
                            fixed.push(*cn);
                            lparent.insert(*c, root);
                        } else {
                            kids.push(*cn);
                            lparent.insert(*c, id);
                        }
                    }
                }
                if id == root {
                    st.size = Size { width: Dimension::length(w), height: Dimension::length(h) };
                    st.position = Position::Relative;
                    st.inset = taffy::Rect { top: LengthPercentageAuto::auto(), right: LengthPercentageAuto::auto(), bottom: LengthPercentageAuto::auto(), left: LengthPercentageAuto::auto() };
                    st.margin = taffy::Rect::zero();
                    st.display = Display::Flex;
                }
                ta.new_with_children(st, &kids).unwrap()
            }
        };
        map.insert(id, node);
    }
    let Some(&troot) = map.get(&root) else {
        return LayoutOut { text_boxes: HashMap::new() };
    };
    for f in fixed {
        let _ = ta.add_child(troot, f);
    }
    let mut cache: HashMap<(u32, u32), (f32, f32)> = HashMap::new();
    {
        let nodes = &tree.nodes;
        let _ = ta.compute_layout_with_measure(
            troot,
            Size { width: AvailableSpace::Definite(w), height: AvailableSpace::Definite(h) },
            |known, avail, _nid, ctx, _style| {
                let Some(ctx) = ctx else { return Size::ZERO };
                match *ctx {
                    Ctx::Text(id) | Ctx::Input(id) => {
                        let Some(n) = nodes.get(&id) else { return Size::ZERO };
                        let maxw = match known.width {
                            Some(kw) => Some(kw),
                            None => match avail.width {
                                AvailableSpace::Definite(x) => Some(x),
                                AvailableSpace::MinContent => Some(0.0),
                                AvailableSpace::MaxContent => None,
                            },
                        };
                        let editable = matches!(*ctx, Ctx::Input(_));
                        let key = (id, maxw.map(|m| (m * 4.0) as u32).unwrap_or(u32::MAX));
                        let (tw, th) = *cache.entry(key).or_insert_with(|| {
                            let s = &n.style;
                            let lh = text::line_px(s.font_size, s.line_height);
                            if editable && n.kind == Kind::Input {
                                (180.0, lh)
                            } else if editable {
                                let l = text_layout(n, maxw);
                                (220.0, l.height.max(lh * 2.0))
                            } else {
                                let l = text_layout(n, maxw);
                                (l.width, l.height)
                            }
                        });
                        Size { width: known.width.unwrap_or(tw), height: known.height.unwrap_or(th) }
                    }
                    Ctx::Image(id) => {
                        let Some(n) = nodes.get(&id) else { return Size::ZERO };
                        let (iw, ih) = image_size(n.prop("src")).unwrap_or((0.0, 0.0));
                        match (known.width, known.height) {
                            (Some(kw), Some(kh)) => Size { width: kw, height: kh },
                            (Some(kw), None) if iw > 0.0 => Size { width: kw, height: kw * ih / iw },
                            (None, Some(kh)) if ih > 0.0 => Size { width: kh * iw / ih, height: kh },
                            _ => Size { width: iw, height: ih },
                        }
                    }
                }
            },
        );
    }
    // positions
    let mut text_boxes = HashMap::new();
    for &id in &order {
        let Some(&tn) = map.get(&id) else { continue };
        let l = *ta.layout(tn).unwrap();
        let lp_id = if id == root { 0 } else { lparent.get(&id).copied().unwrap_or(0) };
        let is_fixed = tree.nodes.get(&id).map(|n| n.style.pos == Pos::Fixed).unwrap_or(false);
        let (ox, oy, sx, sy, pvis) = if id == root || lp_id == 0 {
            (0.0, 0.0, 0.0, 0.0, true)
        } else {
            let p = &tree.nodes[&lp_id];
            if is_fixed {
                (0.0, 0.0, 0.0, 0.0, true)
            } else {
                (p.rect.x, p.rect.y, p.scroll.0, p.scroll.1, p.visible)
            }
        };
        let mut local = Rect::new(l.location.x, l.location.y, l.size.width, l.size.height);
        let n = tree.nodes.get_mut(&id).unwrap();
        n.visible = pvis && !n.style.display_none;
        // a moving transition: interpolate from where it was
        if let Some(a) = n.anim.as_ref() {
            if let Some(from) = a.from_rect {
                let t = if a.dur > 0.0 { ((now - a.start) / a.dur).clamp(0.0, 1.0) as f32 } else { 1.0 };
                let e = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t);
                if from != local {
                    local = from.lerp(&local, e);
                }
            }
        }
        n.local = Rect::new(l.location.x, l.location.y, l.size.width, l.size.height);
        n.rect = Rect::new(ox + local.x - sx, oy + local.y - sy, local.w, local.h);
        n.border = [l.border.top, l.border.right, l.border.bottom, l.border.left];
        n.padding = [l.padding.top, l.padding.right, l.padding.bottom, l.padding.left];
        // the scrollable extent: content plus the end padding
        n.content_w = (l.content_size.width + l.padding.right).max(l.size.width - l.border.left - l.border.right);
        n.content_h = (l.content_size.height + l.padding.bottom).max(l.size.height - l.border.top - l.border.bottom);
        let (mx, my) = n.max_scroll();
        n.scroll.0 = n.scroll.0.clamp(0.0, mx);
        n.scroll.1 = n.scroll.1.clamp(0.0, my);
        n.scroll_target.0 = n.scroll_target.0.clamp(0.0, mx);
        n.scroll_target.1 = n.scroll_target.1.clamp(0.0, my);
        if let Some(a) = anon.get(&id) {
            let al = ta.layout(*a).unwrap();
            text_boxes.insert(id, Rect::new(n.rect.x + al.location.x, n.rect.y + al.location.y, al.size.width, al.size.height));
        }
    }
    LayoutOut { text_boxes }
}
