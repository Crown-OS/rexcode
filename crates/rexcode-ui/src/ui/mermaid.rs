//! Flowcharts from fenced `mermaid` blocks.
//!
//! Only a subset of flowcharts is drawn: nodes, their common shapes, links with
//! labels, chains and `&` groups, in any direction. Styling and `click` lines
//! are ignored. The source is untrusted: it is bounded, nothing in it is run or
//! fetched, and what cannot be drawn stays literal code with the reason.
//!
//! Nodes are laid out in ranks. Cycles are broken for ranking only, and links
//! spanning several ranks are routed between the nodes of the ranks they cross.

use std::collections::HashMap;
use std::rc::Rc;

use crownui::ext::{DrawCommand, DrawList, NodeId, Path, Stroke};
use crownui::kit::dialog;
use crownui::prelude::*;

use super::markdown::{TextHook, mounted};
use super::table::{pan, shift_pan, units};
use super::theme::{Look, Palette, palette, tone};

const MAX_SOURCE: usize = 16 * 1024;
const MAX_NODES: usize = 64;
const MAX_EDGES: usize = 128;
const MAX_ID: usize = 64;
const MAX_LABEL: usize = 120;

const TEXT_SIZE: f32 = 13.0;
const LINE_HEIGHT: f32 = 18.0;
const UNIT_WIDTH: f32 = 7.5;
const WRAP_UNITS: usize = 28;
const MAX_LINES: usize = 4;
/// Space between neighbors in a rank, and between ranks.
const NODE_GAP: f32 = 24.0;
const RANK_GAP: f32 = 48.0;
/// Room a link from a node to itself takes beside it.
const LOOP: f32 = 32.0;
const MARGIN: f32 = 8.0;
/// The room inside the dialog.
const VIEW_WIDTH: f32 = 516.0;
const VIEW_HEIGHT: f32 = 440.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Down,
    Up,
    Right,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Rect,
    Rounded,
    Stadium,
    Circle,
    Diamond,
    Hexagon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Solid,
    Dotted,
    Thick,
}

#[derive(Debug, PartialEq)]
struct Node {
    label: String,
    shape: Shape,
}

#[derive(Debug, PartialEq)]
struct Edge {
    from: usize,
    to: usize,
    line: Line,
    arrow: bool,
    label: String,
}

#[derive(Debug, PartialEq)]
struct Chart {
    direction: Direction,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

#[derive(Default)]
struct Builder {
    ids: HashMap<String, usize>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

type Parsed<T> = Result<T, String>;

const OPENERS: [(&str, &str, Shape); 8] = [
    ("((", "))", Shape::Circle),
    ("([", "])", Shape::Stadium),
    ("[[", "]]", Shape::Rect),
    ("[(", ")]", Shape::Rounded),
    ("{{", "}}", Shape::Hexagon),
    ("(", ")", Shape::Rounded),
    ("[", "]", Shape::Rect),
    ("{", "}", Shape::Diamond),
];

fn cleaned(label: &str) -> Parsed<String> {
    let label = label.trim();
    let label = label
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(label);
    if label.chars().count() > MAX_LABEL {
        return Err("a label is too long".into());
    }
    Ok(label
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n"))
}

impl Builder {
    /// Reads one node from the start of `rest`, returning its index.
    fn node(&mut self, rest: &mut &str) -> Parsed<usize> {
        let all = *rest;
        let text = all.trim_start();
        let end = text
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(text.len());
        let (id, mut text) = text.split_at(end);
        if id.is_empty() || id.len() > MAX_ID {
            return Err("expected a node".into());
        }
        let mut given = None;
        if let Some((open, close, shape)) = OPENERS.iter().find(|o| text.starts_with(o.0)) {
            let inside = text[open.len()..].trim_start();
            // A quoted label may hold the closing marks.
            let from = match inside.strip_prefix('"') {
                Some(quoted) => quoted.find('"').ok_or("unclosed quote")? + 2,
                None => 0,
            };
            let at = from + inside[from..].find(close).ok_or("unclosed node label")?;
            given = Some((cleaned(&inside[..at])?, *shape));
            text = &inside[at + close.len()..];
        }
        if let Some(class) = text.strip_prefix(":::") {
            text = class.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '-');
        }
        *rest = text;
        let index = match self.ids.get(id) {
            Some(&index) => index,
            None => {
                if self.nodes.len() >= MAX_NODES {
                    return Err("too many nodes".into());
                }
                self.ids.insert(id.to_owned(), self.nodes.len());
                self.nodes.push(Node {
                    label: id.to_owned(),
                    shape: Shape::Rect,
                });
                self.nodes.len() - 1
            }
        };
        if let Some((label, shape)) = given {
            self.nodes[index] = Node { label, shape };
        }
        Ok(index)
    }

    /// Nodes joined by `&`.
    fn group(&mut self, rest: &mut &str) -> Parsed<Vec<usize>> {
        let mut group = vec![self.node(rest)?];
        loop {
            let all = *rest;
            let Some(after) = all.trim_start().strip_prefix('&') else {
                break;
            };
            *rest = after;
            group.push(self.node(rest)?);
            if group.len() > MAX_NODES {
                return Err("too many nodes".into());
            }
        }
        Ok(group)
    }

    /// The statements of one line.
    fn line(&mut self, line: &str) -> Parsed<()> {
        let mut rest = line.trim();
        while !rest.is_empty() {
            let word = rest.split_whitespace().next().unwrap_or_default();
            match word {
                "classDef" | "class" | "style" | "linkStyle" | "click" => return Ok(()),
                "subgraph" | "end" => return Err("subgraphs are not supported".into()),
                "direction" => return Err("`direction` is not supported".into()),
                _ => {}
            }
            let mut from = self.group(&mut rest)?;
            loop {
                rest = rest.trim_start();
                if rest.is_empty() {
                    return Ok(());
                }
                if let Some(after) = rest.strip_prefix(';') {
                    rest = after.trim_start();
                    break;
                }
                let (line, arrow, mut label) = link(&mut rest)?;
                if let Some(after) = rest.trim_start().strip_prefix('|') {
                    let (inside, after) = after.split_once('|').ok_or("unclosed link label")?;
                    label = cleaned(inside)?;
                    rest = after;
                }
                let to = self.group(&mut rest)?;
                for &a in &from {
                    for &b in &to {
                        if self.edges.len() >= MAX_EDGES {
                            return Err("too many links".into());
                        }
                        self.edges.push(Edge {
                            from: a,
                            to: b,
                            line,
                            arrow,
                            label: label.clone(),
                        });
                    }
                }
                from = to;
            }
        }
        Ok(())
    }
}

/// Reads a link such as `-->`, `-.-`, or `== text ==>`.
fn link(rest: &mut &str) -> Parsed<(Line, bool, String)> {
    let text = *rest;
    let unsupported = || "unsupported link".to_owned();
    if let Some(after) = text.strip_prefix("-.") {
        if let Some(end) = after.trim_start_matches('.').strip_prefix('-') {
            let arrow = end.starts_with('>');
            *rest = &end[usize::from(arrow)..];
            return Ok((Line::Dotted, arrow, String::new()));
        }
        let at = after.find(".-").ok_or_else(unsupported)?;
        let end = &after[at + 2..];
        let arrow = end.starts_with('>');
        *rest = &end[usize::from(arrow)..];
        return Ok((Line::Dotted, arrow, cleaned(&after[..at])?));
    }
    let (mark, line, open) = if text.starts_with("--") {
        ('-', Line::Solid, "---")
    } else if text.starts_with("==") {
        ('=', Line::Thick, "===")
    } else {
        return Err(unsupported());
    };
    let after = text.trim_start_matches(mark);
    let run = text.len() - after.len();
    if let Some(end) = after.strip_prefix('>') {
        *rest = end;
        return Ok((line, true, String::new()));
    }
    if run >= 3 {
        *rest = after;
        return Ok((line, false, String::new()));
    }
    let head = if mark == '-' { "-->" } else { "==>" };
    let (at, arrow) = [(after.find(head), true), (after.find(open), false)]
        .into_iter()
        .filter_map(|(at, arrow)| at.map(|at| (at, arrow)))
        .min()
        .ok_or_else(unsupported)?;
    let label = cleaned(&after[..at])?;
    if label.is_empty() {
        return Err(unsupported());
    }
    *rest = &after[at + 3..];
    Ok((line, arrow, label))
}

fn parse(source: &str) -> Parsed<Chart> {
    if source.len() > MAX_SOURCE {
        return Err("the diagram is too large".into());
    }
    let mut builder = Builder::default();
    let mut direction = None;
    for (number, line) in source.lines().enumerate() {
        let mut line = line.trim();
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        let failed = |why: String| format!("Parse error on line {}: {why}", number + 1);
        if direction.is_none() {
            let (header, after) = line.split_once(';').unwrap_or((line, ""));
            let mut words = header.split_whitespace();
            if !matches!(words.next(), Some("flowchart" | "graph")) {
                return Err(failed("only flowcharts can be drawn".into()));
            }
            direction = Some(match words.next() {
                None | Some("TD" | "TB") => Direction::Down,
                Some("BT") => Direction::Up,
                Some("LR") => Direction::Right,
                Some("RL") => Direction::Left,
                Some(_) => return Err(failed("unknown direction".into())),
            });
            if words.next().is_some() {
                return Err(failed("unexpected text after the direction".into()));
            }
            line = after;
        }
        builder.line(line).map_err(failed)?;
    }
    match direction {
        Some(direction) if !builder.nodes.is_empty() => Ok(Chart {
            direction,
            nodes: builder.nodes,
            edges: builder.edges,
        }),
        _ => Err("the diagram has no nodes".into()),
    }
}

/// The label as the lines shown, wrapped and bounded.
fn wrap(label: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for part in label.split('\n') {
        let (mut line, mut width) = (String::new(), 0);
        for word in part.split_whitespace() {
            let needed: usize = word.chars().map(units).sum();
            if width > 0 && width + 1 + needed > WRAP_UNITS {
                lines.push(std::mem::take(&mut line));
                width = 0;
            }
            if width > 0 {
                line.push(' ');
                width += 1;
            }
            for character in word.chars() {
                if width + units(character) > WRAP_UNITS {
                    lines.push(std::mem::take(&mut line));
                    width = 0;
                }
                line.push(character);
                width += units(character);
            }
        }
        lines.push(line);
    }
    if lines.len() > MAX_LINES {
        lines.truncate(MAX_LINES);
        if let Some(last) = lines.last_mut() {
            last.push('…');
        }
    }
    lines
}

fn text_size(lines: &[String]) -> (f32, f32) {
    let widest = lines
        .iter()
        .map(|line| line.chars().map(units).sum::<usize>())
        .max()
        .unwrap_or(0);
    (widest as f32 * UNIT_WIDTH, lines.len() as f32 * LINE_HEIGHT)
}

fn node_size(shape: Shape, lines: &[String]) -> (f32, f32) {
    let (width, height) = text_size(lines);
    match shape {
        Shape::Circle => {
            let side = width.max(height) + 24.0;
            (side, side)
        }
        Shape::Diamond => ((width * 1.5 + 32.0).max(64.0), height * 2.0 + 16.0),
        Shape::Stadium | Shape::Hexagon => ((width + 40.0).max(64.0), height + 16.0),
        Shape::Rect | Shape::Rounded => ((width + 24.0).max(56.0), height + 16.0),
    }
}

#[derive(Debug)]
struct Placed {
    rect: Rect,
    shape: Shape,
    lines: Vec<String>,
}

type Cubic = [Point; 4];

#[derive(Debug)]
struct Route {
    curves: Vec<Cubic>,
    line: Line,
    arrow: bool,
    label: Option<(Rect, Vec<String>)>,
}

#[derive(Debug)]
struct Graph {
    size: Size,
    nodes: Vec<Placed>,
    routes: Vec<Route>,
}

/// Which links close a cycle, and an order in which every other link goes
/// forwards.
fn acyclic(count: usize, edges: &[Edge]) -> (Vec<bool>, Vec<usize>) {
    fn visit(
        node: usize,
        edges: &[Edge],
        out: &[Vec<usize>],
        state: &mut [u8],
        back: &mut [bool],
        order: &mut Vec<usize>,
    ) {
        state[node] = 1;
        for &edge in &out[node] {
            let next = edges[edge].to;
            match state[next] {
                0 => visit(next, edges, out, state, back, order),
                1 => back[edge] = true,
                _ => {}
            }
        }
        state[node] = 2;
        order.push(node);
    }
    let mut out = vec![Vec::new(); count];
    for (index, edge) in edges.iter().enumerate() {
        if edge.from != edge.to {
            out[edge.from].push(index);
        }
    }
    let (mut state, mut back, mut order) = (vec![0; count], vec![false; edges.len()], Vec::new());
    for node in 0..count {
        if state[node] == 0 {
            visit(node, edges, &out, &mut state, &mut back, &mut order);
        }
    }
    order.reverse();
    (back, order)
}

/// A node, or a point a long link passes through.
struct Item {
    rank: usize,
    /// Extent across the ranks, and along them.
    cross: f32,
    main: f32,
    at: f32,
    above: Vec<usize>,
    below: Vec<usize>,
}

fn mean(values: impl ExactSizeIterator<Item = f32>) -> Option<f32> {
    let count = values.len();
    (count > 0).then(|| values.sum::<f32>() / count as f32)
}

/// Orders each rank to shorten crossings, then places it across.
fn arrange(items: &mut [Item], ranks: &mut [Vec<usize>]) {
    let mut place = vec![0.0f32; items.len()];
    for rank in ranks.iter() {
        for (at, &item) in rank.iter().enumerate() {
            place[item] = at as f32;
        }
    }
    for sweep in 0..4 {
        let down = sweep % 2 == 0;
        for step in 0..ranks.len() {
            let index = if down { step } else { ranks.len() - 1 - step };
            let mut keyed: Vec<(f32, usize)> = ranks[index]
                .iter()
                .map(|&item| {
                    let near = if down {
                        &items[item].above
                    } else {
                        &items[item].below
                    };
                    let key = mean(near.iter().map(|&n| place[n])).unwrap_or(place[item]);
                    (key, item)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            ranks[index] = keyed.into_iter().map(|(_, item)| item).collect();
            for (at, &item) in ranks[index].iter().enumerate() {
                place[item] = at as f32;
            }
        }
    }
    let width = |rank: &[usize], items: &[Item]| {
        rank.iter().map(|&i| items[i].cross + NODE_GAP).sum::<f32>() - NODE_GAP
    };
    let widest = ranks.iter().map(|r| width(r, &*items)).fold(0.0, f32::max);
    for rank in ranks.iter() {
        let mut at = (widest - width(rank, &*items)) / 2.0;
        for &item in rank {
            items[item].at = at + items[item].cross / 2.0;
            at += items[item].cross + NODE_GAP;
        }
    }
    // Pull items towards their neighbors, keeping the order.
    for down in [true, false, true] {
        for step in 0..ranks.len() {
            let index = if down { step } else { ranks.len() - 1 - step };
            let mut free = f32::NEG_INFINITY;
            for &item in &ranks[index] {
                let near = if down {
                    &items[item].above
                } else {
                    &items[item].below
                };
                let wanted = mean(near.iter().map(|&n| items[n].at)).unwrap_or(items[item].at);
                let half = items[item].cross / 2.0;
                let at = wanted.max(free + half);
                items[item].at = at;
                free = at + half + NODE_GAP;
            }
        }
    }
}

/// How far the outline of a node is from its center along the ranks, at `off`
/// from the center across them.
fn reach(shape: Shape, cross: f32, main: f32, off: f32) -> f32 {
    let ratio = (2.0 * off / cross).abs().min(1.0);
    main / 2.0
        * match shape {
            Shape::Diamond => 1.0 - ratio,
            Shape::Circle => (1.0 - ratio * ratio).sqrt(),
            _ => 1.0,
        }
}

fn bezier(curve: &Cubic, t: f32) -> Point {
    let u = 1.0 - t;
    let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let (mut x, mut y) = (0.0, 0.0);
    for (point, weight) in curve.iter().zip(weights) {
        x += point.x * weight;
        y += point.y * weight;
    }
    Point::new(x, y)
}

fn layout(chart: &Chart) -> Graph {
    let flat = matches!(chart.direction, Direction::Right | Direction::Left);
    let flip = matches!(chart.direction, Direction::Up | Direction::Left);
    let lines: Vec<_> = chart.nodes.iter().map(|node| wrap(&node.label)).collect();
    let sizes: Vec<_> = chart
        .nodes
        .iter()
        .zip(&lines)
        .map(|(node, lines)| node_size(node.shape, lines))
        .collect();
    let looped: Vec<bool> = (0..chart.nodes.len())
        .map(|n| chart.edges.iter().any(|e| e.from == n && e.to == n))
        .collect();

    let (back, order) = acyclic(chart.nodes.len(), &chart.edges);
    let forward: Vec<(usize, usize)> = chart
        .edges
        .iter()
        .zip(&back)
        .map(
            |(e, &back)| {
                if back { (e.to, e.from) } else { (e.from, e.to) }
            },
        )
        .collect();
    let mut rank = vec![0; chart.nodes.len()];
    for &node in &order {
        for &(from, to) in &forward {
            if from == node && from != to {
                rank[to] = rank[to].max(rank[from] + 1);
            }
        }
    }

    let item = |rank, cross, main| Item {
        rank,
        cross,
        main,
        at: 0.0,
        above: Vec::new(),
        below: Vec::new(),
    };
    let mut items: Vec<Item> = sizes
        .iter()
        .enumerate()
        .map(|(n, &(w, h))| {
            let (cross, main) = if flat { (h, w) } else { (w, h) };
            // Room on both sides keeps the node's position its center.
            let room = if looped[n] { 2.0 * LOOP } else { 0.0 };
            item(rank[n], cross + room, main)
        })
        .collect();
    let chains: Vec<Vec<usize>> = forward
        .iter()
        .map(|&(from, to)| {
            if from == to {
                return Vec::new();
            }
            let mut chain = vec![from];
            for between in rank[from] + 1..rank[to] {
                chain.push(items.len());
                items.push(item(between, 8.0, 0.0));
            }
            chain.push(to);
            for pair in chain.windows(2) {
                items[pair[0]].below.push(pair[1]);
                items[pair[1]].above.push(pair[0]);
            }
            chain
        })
        .collect();
    let count = items.iter().map(|i| i.rank + 1).max().unwrap_or(0);
    let mut ranks = vec![Vec::new(); count];
    for (index, item) in items.iter().enumerate() {
        ranks[item.rank].push(index);
    }
    arrange(&mut items, &mut ranks);

    let labels: Vec<_> = chart
        .edges
        .iter()
        .map(|edge| {
            (!edge.label.is_empty()).then(|| {
                let lines = wrap(&edge.label);
                let (w, h) = text_size(&lines);
                (lines, w + 10.0, h)
            })
        })
        .collect();
    let gap = labels
        .iter()
        .flatten()
        .map(|&(_, w, h)| if flat { w } else { h } + 32.0)
        .fold(RANK_GAP, f32::max);
    // The middle of each rank along the main axis.
    let mut middle = Vec::with_capacity(count);
    let mut start = 0.0;
    for rank in &ranks {
        let thick = rank.iter().map(|&i| items[i].main).fold(0.0, f32::max);
        middle.push((start + thick / 2.0, thick / 2.0));
        start += thick + gap;
    }
    let total = (start - gap).max(0.0);
    let point = |cross: f32, main: f32| {
        let main = if flip { total - main } else { main };
        if flat {
            Point::new(main, cross)
        } else {
            Point::new(cross, main)
        }
    };

    let pair = |e: &Edge| (e.from.min(e.to), e.from.max(e.to));
    let mut routes: Vec<Route> = chart
        .edges
        .iter()
        .enumerate()
        .map(|(index, edge)| {
            let twins = chart.edges.iter().filter(|e| pair(e) == pair(edge)).count();
            let twin = chart.edges[..index]
                .iter()
                .filter(|e| pair(e) == pair(edge))
                .count();
            let offset = (twin as f32 - (twins - 1) as f32 / 2.0) * 16.0;
            let mut curves = Vec::new();
            if edge.from == edge.to {
                let item = &items[edge.from];
                let side = item.at + item.cross / 2.0 - LOOP;
                let main = middle[item.rank].0;
                let out = side + LOOP + twin as f32 * 4.0;
                curves.push([
                    point(side, main - 8.0),
                    point(out, main - 16.0),
                    point(out, main + 16.0),
                    point(side, main + 8.0),
                ]);
            } else {
                let chain = &chains[index];
                let last = chain.len() - 1;
                let mut stops = Vec::new();
                for (step, &i) in chain.iter().enumerate() {
                    let item = &items[i];
                    let (mid, half) = middle[item.rank];
                    if step == 0 || step == last {
                        let node = &chart.nodes[i];
                        let (w, h) = sizes[i];
                        let (cross, main) = if flat { (h, w) } else { (w, h) };
                        let off = offset.clamp(-cross / 3.0, cross / 3.0);
                        let out = reach(node.shape, cross, main, off);
                        let out = if step == 0 { out } else { -out };
                        stops.push((item.at + off, mid + out));
                    } else {
                        // Straight through the rank, clear of its nodes.
                        stops.push((item.at + offset, mid - half));
                        stops.push((item.at + offset, mid + half));
                    }
                }
                for pair in stops.windows(2) {
                    let ((a, from), (b, to)) = (pair[0], pair[1]);
                    let half = (to - from) / 2.0;
                    curves.push([
                        point(a, from),
                        point(a, from + half),
                        point(b, to - half),
                        point(b, to),
                    ]);
                }
                if back[index] {
                    curves.reverse();
                    curves.iter_mut().for_each(|curve| curve.reverse());
                }
            }
            let label = labels[index].as_ref().map(|(lines, w, h)| {
                let t = (twin + 1) as f32 / (twins + 1) as f32;
                // `t` runs over the whole route, not one of its curves.
                let along = t * curves.len() as f32;
                let which = (along as usize).min(curves.len() - 1);
                let at = bezier(&curves[which], along - which as f32);
                let rect = Rect::from_xywh(at.x - w / 2.0, at.y - h / 2.0, *w, *h);
                (rect, lines.clone())
            });
            Route {
                curves,
                line: edge.line,
                arrow: edge.arrow,
                label,
            }
        })
        .collect();

    let mut nodes: Vec<Placed> = chart
        .nodes
        .iter()
        .zip(lines)
        .enumerate()
        .map(|(n, (node, lines))| {
            let (w, h) = sizes[n];
            let at = point(items[n].at, middle[items[n].rank].0);
            Placed {
                rect: Rect::from_xywh(at.x - w / 2.0, at.y - h / 2.0, w, h),
                shape: node.shape,
                lines,
            }
        })
        .collect();

    // Move everything into view.
    let (mut left, mut top) = (f32::INFINITY, f32::INFINITY);
    let (mut right, mut bottom) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    let boxes = nodes.iter().map(|n| n.rect);
    let labelled = routes.iter().filter_map(|r| r.label.as_ref().map(|l| l.0));
    let points = routes
        .iter()
        .flat_map(|r| r.curves.iter().flatten())
        .map(|p| Rect::from_xywh(p.x, p.y, 0.0, 0.0));
    for rect in boxes.chain(labelled).chain(points) {
        left = left.min(rect.origin.x);
        top = top.min(rect.origin.y);
        right = right.max(rect.origin.x + rect.size.width);
        bottom = bottom.max(rect.origin.y + rect.size.height);
    }
    let (dx, dy) = (MARGIN - left, MARGIN - top);
    let shift = |p: &mut Point| *p = Point::new(p.x + dx, p.y + dy);
    for node in &mut nodes {
        shift(&mut node.rect.origin);
    }
    for route in &mut routes {
        route.curves.iter_mut().flatten().for_each(&shift);
        if let Some((rect, _)) = &mut route.label {
            shift(&mut rect.origin);
        }
    }
    Graph {
        size: Size::new(right - left + 2.0 * MARGIN, bottom - top + 2.0 * MARGIN),
        nodes,
        routes,
    }
}

fn polygon(points: &[(f32, f32)]) -> Path {
    let mut path = Path::new();
    for (index, &(x, y)) in points.iter().enumerate() {
        path = if index == 0 {
            path.move_to(Point::new(x, y))
        } else {
            path.line_to(Point::new(x, y))
        };
    }
    path.close()
}

fn paint(graph: &Graph, scale: f32, colors: &Palette, list: &mut DrawList) {
    let scaled = |p: Point| Point::new(p.x * scale, p.y * scale);
    for route in &graph.routes {
        let width = if route.line == Line::Thick { 3.0 } else { 1.5 };
        let stroke = Stroke::rounded(width * scale);
        let mut path = Path::new();
        for (index, curve) in route.curves.iter().enumerate() {
            let [a, b, c, d] = curve.map(scaled);
            if route.line == Line::Dotted {
                // Every other piece of the curve.
                let curve = [a, b, c, d];
                for dash in 0..8 {
                    let from = dash as f32 / 8.0;
                    path = path.move_to(bezier(&curve, from));
                    path = path.line_to(bezier(&curve, from + 0.07));
                }
            } else {
                if index == 0 {
                    path = path.move_to(a);
                }
                path = path.cubic_to(b, c, d);
            }
        }
        list.push(DrawCommand::StrokePath(path, stroke, colors.muted.into()));
        if route.arrow
            && let Some(&[_, _, control, end]) = route.curves.last()
        {
            let (end, control) = (scaled(end), scaled(control));
            let (x, y) = (end.x - control.x, end.y - control.y);
            let length = x.hypot(y).max(f32::EPSILON);
            let (x, y) = (x / length, y / length);
            let (back, side) = (9.0 * scale, 4.5 * scale);
            let head = polygon(&[
                (end.x, end.y),
                (end.x - x * back - y * side, end.y - y * back + x * side),
                (end.x - x * back + y * side, end.y - y * back - x * side),
            ]);
            list.push(DrawCommand::FillPath(head, colors.muted.into()));
        }
    }
    for node in &graph.nodes {
        let (x, y) = (node.rect.origin.x * scale, node.rect.origin.y * scale);
        let (w, h) = (node.rect.size.width * scale, node.rect.size.height * scale);
        let stroke = Stroke::new(scale);
        let radius = match node.shape {
            Shape::Rect => 3.0 * scale,
            Shape::Rounded => 9.0 * scale,
            Shape::Stadium | Shape::Circle => h / 2.0,
            Shape::Diamond | Shape::Hexagon => {
                let path = if node.shape == Shape::Diamond {
                    polygon(&[
                        (x + w / 2.0, y),
                        (x + w, y + h / 2.0),
                        (x + w / 2.0, y + h),
                        (x, y + h / 2.0),
                    ])
                } else {
                    let cut = 12.0 * scale;
                    polygon(&[
                        (x + cut, y),
                        (x + w - cut, y),
                        (x + w, y + h / 2.0),
                        (x + w - cut, y + h),
                        (x + cut, y + h),
                        (x, y + h / 2.0),
                    ])
                };
                list.push(DrawCommand::FillPath(path.clone(), colors.raised.into()));
                list.push(DrawCommand::StrokePath(path, stroke, colors.accent.into()));
                continue;
            }
        };
        let rect = Rect::from_xywh(x, y, w, h);
        let radii = CornerRadii::uniform(radius);
        list.fill(rect, radii, colors.raised);
        list.stroke(rect, radii, scale, colors.accent);
    }
}

/// Centered lines of text over `rect`.
fn caption(rect: Rect, lines: &[String], scale: f32) -> impl View + use<> {
    let lines = lines
        .iter()
        .map(|line| {
            text(line.clone())
                .text_size(TEXT_SIZE * scale)
                .h(LINE_HEIGHT * scale)
                .text_center()
                .truncate()
        })
        .collect::<Vec<_>>();
    vstack(lines)
        .items_stretch()
        .justify_center()
        .absolute()
        .translate(Vector::new(rect.origin.x * scale, rect.origin.y * scale))
        .w(rect.size.width * scale)
        .h(rect.size.height * scale)
}

fn drawing(graph: &Rc<Graph>, scale: f32, look: Signal<Look>) -> impl View + use<> {
    let painted = Rc::clone(graph);
    let (width, height) = (graph.size.width * scale, graph.size.height * scale);
    let shapes = canvas(move |runtime, _, list| {
        paint(&painted, scale, &palette(look.get(runtime)), list);
    })
    .absolute()
    .w(width)
    .h(height);
    let names = graph
        .nodes
        .iter()
        .map(|node| caption(node.rect, &node.lines, scale))
        .collect::<Vec<_>>();
    let labelled = || graph.routes.iter().filter_map(|route| route.label.as_ref());
    // Cover the link under each of its labels.
    let backs = labelled()
        .map(|(rect, _)| {
            vstack(())
                .absolute()
                .translate(Vector::new(rect.origin.x * scale, rect.origin.y * scale))
                .w(rect.size.width * scale)
                .h(rect.size.height * scale)
                .bg(tone(look, |p| p.window))
        })
        .collect::<Vec<_>>();
    let labels = labelled()
        .map(|(rect, lines)| caption(*rect, lines, scale))
        .collect::<Vec<_>>();
    vstack((shapes, names, backs, labels))
        .items_start()
        .relative()
        .w(width)
        .h(height)
        .shrink(0.0)
}

/// The whole diagram in a dialog, scaled to fit as far as it stays legible.
fn lightbox(graph: Rc<Graph>, open: Signal<bool>, look: Signal<Look>) -> impl View {
    component(move |_| {
        let scale = (VIEW_WIDTH / graph.size.width)
            .min(VIEW_HEIGHT / graph.size.height)
            .clamp(0.5, 2.0);
        vstack((
            text("Mermaid diagram").font_semibold(),
            scroll_view(drawing(&graph, scale, look))
                .flex_col()
                .items_start()
                .w(VIEW_WIDTH)
                .h((graph.size.height * scale).min(VIEW_HEIGHT))
                .label("Enlarged diagram"),
            button("Close").on_click(move |cx, _| open.set(cx, false)),
        ))
        .items_center()
        .gap(8.0)
    })
}

fn source_text(
    source: Signal<String>,
    scheme: Signal<Look>,
    start: usize,
    hook: TextHook,
) -> impl View {
    let content = text(bind(move |rt| source.get(rt)))
        .font_family("monospace")
        .text_size(13.0);
    vstack(mounted(content, move |cx: &mut Cx, node: NodeId| {
        hook(cx, (start, 0), node)
    }))
    .items_stretch()
    .px(10.0)
    .py(4.0)
    .bg(tone(scheme, |p| p.window))
}

/// The diagram in its frame, or the code and why it cannot be drawn. `block` is
/// the index of the block, for the text hooks; `label` is the text part of the
/// language name.
pub(super) fn diagram(
    source: Signal<String>,
    language: String,
    scheme: Signal<Look>,
    (block, label): (usize, usize),
    hook: TextHook,
) -> impl View {
    component(move |cx| {
        let showing = cx.signal(false);
        keyed(
            move |rt| source.get(rt),
            move |cx, written: String| {
                let title = {
                    let hook = Rc::clone(&hook);
                    mounted(
                        text(language.clone())
                            .text_size(11.0)
                            .text_color(tone(scheme, |p| p.muted)),
                        move |cx: &mut Cx, node: NodeId| hook(cx, (block, label), node),
                    )
                    .flex_1()
                };
                let copy =
                    button("Copy")
                        .label("Copy code")
                        .text_size(11.0)
                        .on_click(move |cx, _| {
                            let code = source.with_untracked(cx, String::clone);
                            cx.copy_to_clipboard(code);
                        });
                let chart = parse(&written).map(|chart| Rc::new(layout(&chart)));
                let graph = match chart {
                    Ok(graph) => graph,
                    Err(why) => {
                        return vstack((
                            hstack((title, copy)).items_center(),
                            source_text(source, scheme, block, Rc::clone(&hook)),
                            text(format!("Couldn't draw this diagram: {why}"))
                                .text_size(11.0)
                                .text_color(tone(scheme, |p| p.muted)),
                        ))
                        .items_stretch()
                        .gap(4.0)
                        .boxed();
                    }
                };
                let toggle = button(bind(move |rt| {
                    if showing.get(rt) {
                        "Show diagram".to_owned()
                    } else {
                        "Show source".to_owned()
                    }
                }))
                .text_size(11.0)
                .on_click(move |cx, _| {
                    let next = !showing.with_untracked(cx, |shown| *shown);
                    showing.set(cx, next);
                });
                let open = cx.signal(false);
                let hook = Rc::clone(&hook);
                let body = keyed(
                    move |rt| showing.get(rt),
                    move |cx, shown| {
                        if shown {
                            return source_text(source, scheme, block, Rc::clone(&hook)).boxed();
                        }
                        let picture = vstack(drawing(&graph, 1.0, scheme))
                            .items_start()
                            .role(Role::Button)
                            .label("View diagram")
                            .cursor(CursorIcon::Pointer)
                            .on_click(move |cx, _| open.set(cx, true));
                        let handle = ScrollHandle::new(cx);
                        let viewport = scroll_view(picture)
                            .scroll_handle(handle)
                            .flex_col()
                            .items_start()
                            .min_w(0.0)
                            .shrink(0.0)
                            .label("Diagram")
                            .on_wheel(move |cx, event| {
                                if let Some(distance) =
                                    shift_pan(event.modifiers.shift_key, event.delta)
                                    && pan(cx, handle, distance)
                                {
                                    event.prevent_default();
                                }
                            })
                            .on_scroll(|_, event| event.stop_propagation());
                        let graph = Rc::clone(&graph);
                        vstack((
                            viewport,
                            dialog(open, move || lightbox(Rc::clone(&graph), open, scheme)),
                        ))
                        .items_stretch()
                        .boxed()
                    },
                )
                .items_stretch();
                vstack((hstack((title, toggle, copy)).items_center().gap(6.0), body))
                    .items_stretch()
                    .gap(4.0)
                    .p(6.0)
                    .rounded(8.0)
                    .border(1.0)
                    .border_color(tone(scheme, |p| p.border))
                    .boxed()
            },
        )
        .items_stretch()
    })
}

#[cfg(test)]
mod tests {
    use anyhow::Context;
    use crownui::ext::{PointerButton, PointerEvent, Ui, WindowEvent};

    use super::*;

    fn chart(source: &str) -> anyhow::Result<Chart> {
        parse(source).map_err(anyhow::Error::msg)
    }

    #[test]
    fn reads_shapes_links_chains_and_groups() -> anyhow::Result<()> {
        let found = chart(
            "%% note\nflowchart LR\n A([Start]) -->|go| B{\"Is [it]?\"}; B -- no --> C((c))\n\
             B -. maybe .-> D & E === F:::big\nstyle A fill:#f00",
        )?;
        assert_eq!(found.direction, Direction::Right);
        assert_eq!(found.nodes.len(), 6);
        assert_eq!(found.nodes[1].label, "Is [it]?");
        assert_eq!(found.nodes[1].shape, Shape::Diamond);
        let links: Vec<_> = found
            .edges
            .iter()
            .map(|e| (e.from, e.to, e.line, e.arrow, e.label.as_str()))
            .collect();
        assert_eq!(
            links,
            [
                (0, 1, Line::Solid, true, "go"),
                (1, 2, Line::Solid, true, "no"),
                (1, 3, Line::Dotted, true, "maybe"),
                (1, 4, Line::Dotted, true, "maybe"),
                (3, 5, Line::Thick, false, ""),
                (4, 5, Line::Thick, false, ""),
            ]
        );
        Ok(())
    }

    #[test]
    fn says_why_it_cannot_draw() {
        let many: String = (0..=MAX_NODES).map(|n| format!("n{n}\n")).collect();
        for (source, why) in [
            ("not a diagram at all", "line 1"),
            ("sequenceDiagram\nA->>B: hi", "only flowcharts"),
            ("flowchart TD\nA[open", "line 2: unclosed"),
            ("flowchart TD\nA -->", "expected a node"),
            ("flowchart TD\nA <--> B", "unsupported link"),
            ("flowchart TD\nsubgraph x\nend", "subgraphs"),
            ("flowchart TD", "no nodes"),
            (&format!("flowchart TD\n{many}"), "too many nodes"),
            (&"x".repeat(MAX_SOURCE + 1), "too large"),
        ] {
            let found = parse(source).err().unwrap_or_default();
            assert!(found.contains(why), "{source:.40}: {found}");
        }
    }

    #[test]
    fn lays_out_every_direction_without_overlap() -> anyhow::Result<()> {
        for direction in ["TD", "BT", "LR", "RL"] {
            let chart = chart(&format!(
                "graph {direction}\nA-->B & C-->D\nD-->A\nA-->D\nD-->D\nA-->|again|B"
            ))?;
            let graph = layout(&chart);
            for (at, node) in graph.nodes.iter().enumerate() {
                for other in &graph.nodes[at + 1..] {
                    let (a, b) = (node.rect, other.rect);
                    assert!(
                        a.origin.x + a.size.width <= b.origin.x
                            || b.origin.x + b.size.width <= a.origin.x
                            || a.origin.y + a.size.height <= b.origin.y
                            || b.origin.y + b.size.height <= a.origin.y,
                        "{direction}: {a:?} {b:?}"
                    );
                }
            }
            for point in graph.routes.iter().flat_map(|r| r.curves.iter().flatten()) {
                assert!(point.x >= 0.0 && point.x <= graph.size.width);
                assert!(point.y >= 0.0 && point.y <= graph.size.height);
            }
            let (a, d) = (graph.nodes[0].rect.origin, graph.nodes[3].rect.origin);
            match direction {
                "TD" => assert!(a.y < d.y),
                "BT" => assert!(a.y > d.y),
                "LR" => assert!(a.x < d.x),
                _ => assert!(a.x > d.x),
            }
        }
        Ok(())
    }

    #[test]
    fn source_and_diagram_swap() -> anyhow::Result<()> {
        let mut ui = Ui::new(component(|cx| {
            let source = cx.signal("flowchart TD\nA[Alpha] --> B".to_owned());
            let scheme = cx.signal(Look {
                hide_emails: false,
                scheme: ColorScheme::Light,
                accent: None,
                weight: Default::default(),
            });
            diagram(
                source,
                "mermaid".into(),
                scheme,
                (0, 1),
                Rc::new(|_, _, _| {}),
            )
        }));
        ui.set_viewport(Size::new(640.0, 600.0));
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut cache = view::TextCache::new(graphics::RecordingTextSystem);
        let mut frame = |ui: &mut Ui| {
            ui.update(std::time::Duration::ZERO);
            ui.layout(&mut layout, &mut cache);
            let _ = ui.take_frame();
            cache.finish_frame();
        };
        frame(&mut ui);
        let tree = ui.semantic_tree();
        let shown = tree.to_string();
        assert!(shown.contains("View diagram"), "{shown}");
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        let mut toggle = None;
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.name.as_deref() == Some("Show source") {
                    toggle = Some(node.bounds);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        let bounds = toggle.context("no toggle")?;
        let at = Point::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        let mut press = PointerEvent::mouse(at);
        press.button = Some(PointerButton::Primary);
        ui.handle_event(&WindowEvent::PointerDown(press));
        ui.handle_event(&WindowEvent::PointerUp(press));
        frame(&mut ui);
        let shown = ui.semantic_tree().to_string();
        assert!(shown.contains("Show diagram"), "{shown}");
        assert!(shown.contains("flowchart TD"), "{shown}");
        assert!(!shown.contains("View diagram"), "{shown}");
        Ok(())
    }
}
