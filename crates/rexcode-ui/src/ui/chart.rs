//! Line and bar charts from the JSON of a fenced `chart` block.
//!
//! The source is untrusted and may still be streaming in. Anything that is not
//! a complete chart within the limits below is shown as literal code.
//!
//! ```json
//! {"type": "bar", "title": "Build time", "x": ["Jan", "Feb"],
//!  "series": [{"name": "Compile", "values": [42, null]}],
//!  "stacked": false, "fmt": {"unit": "s", "decimals": 1}}
//! ```

use std::rc::Rc;

use crownui::ext::{DrawCommand, DrawList, Kind, Listener, NodeId, Path, Stroke};
use crownui::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::theme::typography::{code_font, sized};
use super::theme::{Look, Palette, palette, tone};

const MAX_SOURCE: usize = 32 * 1024;
const MAX_POINTS: usize = 200;
const MAX_SERIES: usize = 8;
const MAX_LABEL: usize = 40;
const MAX_TITLE: usize = 120;
const MAX_MAGNITUDE: f64 = 1e12;
const MAX_X_LABELS: usize = 8;

const HEIGHT: f32 = 180.0;
/// Space above and below the plot, half the height of a y label.
const PAD: f32 = 8.0;
const Y_WIDTH: f32 = 64.0;
const TOOLTIP_WIDTH: f32 = 180.0;

#[derive(Deserialize)]
struct Input {
    r#type: Mark,
    #[serde(default)]
    title: String,
    x: Vec<Value>,
    series: Vec<InputSeries>,
    #[serde(default)]
    stacked: bool,
    #[serde(default)]
    fmt: Format,
}

#[derive(Deserialize)]
struct InputSeries {
    #[serde(default)]
    name: String,
    values: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mark {
    Line,
    Bar,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
struct Format {
    #[serde(default)]
    unit: String,
    decimals: Option<u8>,
}

#[derive(Debug, PartialEq)]
struct Series {
    name: String,
    values: Vec<Option<f64>>,
}

#[derive(Debug, PartialEq)]
struct Spec {
    mark: Mark,
    title: String,
    x: Vec<String>,
    series: Vec<Series>,
    stacked: bool,
    format: Format,
    axis: Axis,
}

/// A y axis from `low`, in `steps` intervals of `step`. It always includes zero.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Axis {
    low: f64,
    step: f64,
    steps: u8,
}

impl Axis {
    fn around(min: f64, max: f64) -> Self {
        let max = if max - min > 0.0 { max } else { min + 1.0 };
        let raw = (max - min) / 4.0;
        let magnitude = 10f64.powf(raw.log10().floor());
        let step = [1.0, 2.0, 2.5, 5.0]
            .into_iter()
            .map(|nice| nice * magnitude)
            .find(|step| *step >= raw)
            .unwrap_or(10.0 * magnitude);
        let low = (min / step).floor() * step;
        // At most 4 intervals of span, plus one from rounding `low` down.
        let steps = ((max - low) / step - 1e-9).ceil().clamp(1.0, 6.0) as u8;
        Self { low, step, steps }
    }

    fn tick(&self, index: u8) -> f64 {
        self.low + self.step * f64::from(index)
    }

    /// Where `value` is, from 0 at the bottom to 1 at the top.
    fn fraction(&self, value: f64) -> f32 {
        ((value - self.low) / (self.step * f64::from(self.steps))) as f32
    }
}

fn clipped(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn parse(source: &str) -> Option<Spec> {
    if source.len() > MAX_SOURCE {
        return None;
    }
    let input: Input = serde_json::from_str(source).ok()?;
    let points = input.x.len();
    if !(1..=MAX_POINTS).contains(&points) || !(1..=MAX_SERIES).contains(&input.series.len()) {
        return None;
    }
    let x = input
        .x
        .into_iter()
        .map(|label| match label {
            Value::String(label) => Some(clipped(&label, MAX_LABEL)),
            Value::Number(label) => Some(clipped(&label.to_string(), MAX_LABEL)),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let series = input
        .series
        .into_iter()
        .map(|series| {
            if series.values.len() != points {
                return None;
            }
            let values = series
                .values
                .iter()
                .map(|value| match value {
                    Value::Null | Value::Bool(false) => Some(None),
                    value => value
                        .as_f64()
                        .filter(|value| value.abs() <= MAX_MAGNITUDE)
                        .map(Some),
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Series {
                name: clipped(&series.name, MAX_LABEL),
                values,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if series.iter().all(|s| s.values.iter().all(Option::is_none)) {
        return None;
    }
    let stacked = input.stacked && input.r#type == Mark::Bar;
    let (mut min, mut max) = (0f64, 0f64);
    for index in 0..points {
        let (mut down, mut up) = (0f64, 0f64);
        for value in series.iter().filter_map(|s| s.values[index]) {
            if stacked {
                if value < 0.0 {
                    down += value;
                } else {
                    up += value;
                }
            } else {
                min = min.min(value);
                max = max.max(value);
            }
        }
        min = min.min(down);
        max = max.max(up);
    }
    Some(Spec {
        mark: input.r#type,
        title: clipped(&input.title, MAX_TITLE),
        x,
        series,
        stacked,
        format: Format {
            unit: clipped(&input.fmt.unit, 8),
            decimals: input.fmt.decimals.map(|decimals| decimals.min(6)),
        },
        axis: Axis::around(min, max),
    })
}

/// `value` with at most `decimals` decimals and no trailing zeros.
fn trimmed(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    if text == "-0" { "0" } else { text }.to_owned()
}

impl Spec {
    fn value(&self, value: f64) -> String {
        let number = match self.format.decimals {
            Some(decimals) => format!("{value:.0$}", usize::from(decimals)),
            None if value != 0.0 && value.abs() < 0.01 => format!("{value:e}"),
            None => trimmed(value, 2),
        };
        format!("{number}{}", self.format.unit)
    }

    fn tick_label(&self, index: u8) -> String {
        let decimals = (1.0 - self.axis.step.log10().floor()).clamp(0.0, 12.0) as usize;
        let value = self.axis.tick(index);
        format!("{}{}", trimmed(value, decimals), self.format.unit)
    }

    /// What the tooltip says about the points at `index`.
    fn readout(&self, index: usize) -> String {
        let mut text = self.x.get(index).cloned().unwrap_or_default();
        for series in &self.series {
            let Some(Some(value)) = series.values.get(index) else {
                continue;
            };
            text.push('\n');
            if !series.name.is_empty() {
                text.push_str(&series.name);
                text.push_str(": ");
            }
            text.push_str(&self.value(*value));
        }
        text
    }

    /// The index with a value whose column is closest to `x` in a plot of `width`.
    fn nearest(&self, x: f32, width: f32) -> Option<usize> {
        let band = width / self.x.len() as f32;
        let distance = |index: usize| ((index as f32 + 0.5) * band - x).abs();
        (0..self.x.len())
            .filter(|&index| self.series.iter().any(|s| s.values[index].is_some()))
            .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
    }

    fn description(&self) -> String {
        let kind = match self.mark {
            Mark::Line => "Line chart",
            Mark::Bar => "Bar chart",
        };
        if self.title.is_empty() {
            kind.to_owned()
        } else {
            format!("{kind}: {}", self.title)
        }
    }
}

fn series_color(palette: &Palette, index: usize) -> Color {
    const OTHERS: [u32; MAX_SERIES - 1] = [
        0xe8791e, 0x2f9e62, 0xd6498f, 0x1796a8, 0xb58900, 0x9461d1, 0xd64545,
    ];
    match index.checked_sub(1) {
        None => palette.accent,
        Some(other) => rgb(OTHERS[other % OTHERS.len()]),
    }
}

fn paint(spec: &Spec, hover: Option<usize>, colors: &Palette, size: Size, list: &mut DrawList) {
    let (width, height) = (size.width, size.height - 2.0 * PAD);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let y = |value: f64| PAD + height * (1.0 - spec.axis.fraction(value));
    let band = width / spec.x.len() as f32;
    let center = |index: usize| (index as f32 + 0.5) * band;
    let rect = |list: &mut DrawList, x, y, w, h, radius: f32, color: Color| {
        list.fill(
            Rect::from_xywh(x, y, w, h),
            CornerRadii::uniform(radius),
            color,
        );
    };

    for tick in 0..=spec.axis.steps {
        rect(
            list,
            0.0,
            y(spec.axis.tick(tick)) - 0.5,
            width,
            1.0,
            0.0,
            colors.border,
        );
    }
    if let Some(index) = hover {
        match spec.mark {
            Mark::Bar => {
                let x = index as f32 * band;
                rect(list, x, PAD, band, height, 4.0, colors.raised);
            }
            Mark::Line => {
                let x = center(index) - 0.5;
                rect(list, x, PAD, 1.0, height, 0.0, colors.muted);
            }
        }
    }

    match spec.mark {
        Mark::Bar => {
            let group = band * 0.72;
            let each = if spec.stacked {
                group
            } else {
                group / spec.series.len() as f32
            };
            for index in 0..spec.x.len() {
                let (mut down, mut up) = (0f64, 0f64);
                for (number, series) in spec.series.iter().enumerate() {
                    let Some(value) = series.values[index] else {
                        continue;
                    };
                    let mut x = index as f32 * band + (band - group) / 2.0;
                    let (from, to) = if !spec.stacked {
                        x += number as f32 * each;
                        (0.0, value)
                    } else {
                        let total = if value < 0.0 { &mut down } else { &mut up };
                        let from = *total;
                        *total += value;
                        (from, *total)
                    };
                    let (top, bottom) = (y(from.max(to)), y(from.min(to)));
                    rect(
                        list,
                        x,
                        top,
                        (each - 1.0).max(1.0),
                        bottom - top,
                        (each / 4.0).min(3.0),
                        series_color(colors, number),
                    );
                }
            }
        }
        Mark::Line => {
            for (number, series) in spec.series.iter().enumerate() {
                let color = series_color(colors, number);
                let mut path = Path::new();
                let mut drawing = false;
                for (index, value) in series.values.iter().enumerate() {
                    let Some(value) = *value else {
                        drawing = false;
                        continue;
                    };
                    let point = Point::new(center(index), y(value));
                    path = if drawing {
                        path.line_to(point)
                    } else {
                        path.move_to(point)
                    };
                    drawing = true;
                }
                list.push(DrawCommand::StrokePath(
                    path,
                    Stroke::new(2.0),
                    color.into(),
                ));
                for (index, value) in series.values.iter().enumerate() {
                    let Some(value) = *value else {
                        continue;
                    };
                    let alone = (index == 0 || series.values[index - 1].is_none())
                        && series.values.get(index + 1).copied().flatten().is_none();
                    let radius = if hover == Some(index) {
                        4.0
                    } else if alone || band >= 14.0 {
                        2.5
                    } else {
                        continue;
                    };
                    rect(
                        list,
                        center(index) - radius,
                        y(value) - radius,
                        2.0 * radius,
                        2.0 * radius,
                        radius,
                        color,
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Hover {
    index: usize,
    /// The tooltip's left edge within the plot.
    left: f32,
}

/// The canvas, which also tracks the point nearest to the pointer.
struct Plot {
    spec: Rc<Spec>,
    hover: Signal<Option<Hover>>,
    look: Signal<Look>,
}

impl Kind for Plot {
    const NAME: &'static str = "chart";

    fn mount(self, cx: &mut Cx, node: NodeId) {
        let Self { spec, hover, look } = self;
        cx.set_role(node, Role::Image);
        for listener in [Listener::PointerEnter, Listener::PointerMove] {
            let spec = Rc::clone(&spec);
            cx.add_listener(
                node,
                listener(Box::new(move |cx, event| {
                    track(cx, node, &spec, hover, event.position);
                })),
            );
        }
        for listener in [Listener::PointerLeave, Listener::PointerCancel] {
            cx.add_listener(node, listener(Box::new(move |cx, _| hover.set(cx, None))));
        }
        cx.set_canvas(node, move |runtime, size, list| {
            let index = hover.with(runtime, |hover| hover.map(|hover| hover.index));
            paint(&spec, index, &palette(look.get(runtime)), size, list);
        });
    }
}

fn track(cx: &mut Cx, node: NodeId, spec: &Spec, hover: Signal<Option<Hover>>, pointer: Point) {
    let Some(rect) = cx.tree().get(node).map(|node| node.geometry().window_rect) else {
        return;
    };
    let width = rect.size.width;
    let next = spec.nearest(pointer.x - rect.origin.x, width).map(|index| {
        let anchor = (index as f32 + 0.5) * width / spec.x.len() as f32;
        let left = if anchor + 8.0 + TOOLTIP_WIDTH <= width {
            anchor + 8.0
        } else {
            (anchor - 8.0 - TOOLTIP_WIDTH).max(0.0)
        };
        Hover { index, left }
    });
    // Motion within one column redraws nothing.
    if hover.with_untracked(cx, |current| *current != next) {
        hover.set(cx, next);
    }
}

fn view(cx: &mut Cx, spec: Rc<Spec>, look: Signal<Look>) -> AnyView {
    let hover = cx.signal(None::<Hover>);
    let muted = move || tone(look, |p| p.muted);

    let title = (!spec.title.is_empty()).then(|| text(spec.title.clone()).font_semibold());
    let legend = (spec.series.len() > 1).then(|| {
        let entries = spec.series.iter().enumerate().map(|(number, series)| {
            let name = if series.name.is_empty() {
                format!("Series {}", number + 1)
            } else {
                series.name.clone()
            };
            let color = bind(move |runtime| series_color(&palette(look.get(runtime)), number));
            hstack((
                vstack(()).size(8.0).rounded(2.0).bg(color),
                text(name).text_size(sized(11.0)).text_color(muted()),
            ))
            .items_center()
            .gap(4.0)
        });
        hstack(entries.collect::<Vec<_>>()).flex_wrap().gap(10.0)
    });

    let y_labels = (0..=spec.axis.steps)
        .rev()
        .map(|tick| {
            text(spec.tick_label(tick))
                .h(2.0 * PAD)
                .text_size(sized(11.0))
                .text_right()
                .truncate()
                .text_color(muted())
        })
        .collect::<Vec<_>>();
    let y_axis = vstack(y_labels)
        .items_stretch()
        .justify_between()
        .w(Y_WIDTH)
        .h(HEIGHT)
        .pr(6.0)
        .shrink(0.0);

    let label = Rc::clone(&spec);
    let plot = Element::new(Plot {
        spec: Rc::clone(&spec),
        hover,
        look,
    })
    .h(HEIGHT)
    .label(bind(move |rt| {
        hover.with(rt, |active| {
            let mut text = label.description();
            if let Some(active) = active {
                text.push_str(", ");
                text.push_str(&label.readout(active.index));
            }
            text
        })
    }));

    let readout = Rc::clone(&spec);
    let tooltip = vstack(
        text(bind(move |runtime| {
            hover.with(runtime, |hover| {
                hover.map_or_else(String::new, |hover| readout.readout(hover.index))
            })
        }))
        .text_size(sized(12.0)),
    )
    .items_stretch()
    .absolute()
    .w(TOOLTIP_WIDTH)
    .p(6.0)
    .rounded(6.0)
    .border(1.0)
    .border_color(tone(look, |p| p.border))
    .bg(tone(look, |p| p.surface))
    .translate_x(bind(move |runtime| {
        hover.with(runtime, |hover| hover.map_or(0.0, |hover| hover.left))
    }))
    .hidden(bind(move |runtime| hover.with(runtime, Option::is_none)))
    .pointer_events_none()
    .z(1);

    // Long axes name every few columns, each label spanning the ones it starts.
    let points = spec.x.len();
    let every = points.div_ceil(MAX_X_LABELS);
    let x_labels = (0..points)
        .step_by(every)
        .map(|index| {
            let label = text(spec.x[index].clone())
                .text_size(sized(11.0))
                .truncate()
                .text_color(muted());
            let label = if every == 1 {
                label.text_center()
            } else {
                label
            };
            vstack(label)
                .items_stretch()
                .grow(every.min(points - index) as f32)
                .basis(0.0)
                .min_w(0.0)
        })
        .collect::<Vec<_>>();

    vstack((
        title,
        legend,
        hstack((
            y_axis,
            vstack((plot, tooltip))
                .items_stretch()
                .relative()
                .flex_1()
                .min_w(0.0),
        ))
        .items_start(),
        hstack(x_labels).pl(Y_WIDTH),
    ))
    .items_stretch()
    .gap(4.0)
    .pt(8.0)
    .boxed()
}

/// The chart described by `source`, or `source` as literal code if it is not one.
pub(super) fn chart(source: Signal<String>, scheme: Signal<super::theme::Look>) -> impl View {
    keyed(
        move |runtime| source.with(runtime, |source| parse(source).map(Rc::new)),
        move |cx, spec| match spec {
            Some(spec) => view(cx, spec, scheme),
            None => vstack(
                text(bind(move |runtime| source.get(runtime)))
                    .modifier(code_font())
                    .text_size(sized(13.0)),
            )
            .items_stretch()
            .px(10.0)
            .pt(8.0)
            .bg(tone(scheme, |p| p.window))
            .boxed(),
        },
    )
    .items_stretch()
}

#[cfg(test)]
mod tests {
    use ::semantics::Role;
    use anyhow::Context;
    use crownui::ext::{PointerEvent, Ui, WindowEvent};

    use super::*;
    use crate::ui::theme::preferences::TextWeight;

    const BARS: &str = r#"{"type":"bar","x":["Jan","Feb"],"fmt":{"unit":"s"},
        "series":[{"name":"Compile","values":[42,38]},{"name":"Link","values":[12,null]}]}"#;

    fn spec(source: &str) -> anyhow::Result<Spec> {
        parse(source).context("not a chart")
    }

    #[test]
    fn rejects_what_is_not_a_bounded_chart() {
        let long = vec!["1"; MAX_POINTS + 1].join(",");
        for source in [
            "",
            "{",
            r#"{"type":"pie","x":["a"],"series":[{"values":[1]}]}"#,
            r#"{"type":"bar","x":[],"series":[{"values":[]}]}"#,
            r#"{"type":"bar","x":["a"],"series":[]}"#,
            r#"{"type":"bar","x":["a"],"series":[{"values":[1,2]}]}"#,
            r#"{"type":"bar","x":["a"],"series":[{"values":["1"]}]}"#,
            r#"{"type":"bar","x":["a"],"series":[{"values":[1e300]}]}"#,
            r#"{"type":"bar","x":["a"],"series":[{"values":[null]}]}"#,
            &format!(r#"{{"type":"line","x":[{long}],"series":[{{"values":[{long}]}}]}}"#),
            &format!("{BARS}{}", " ".repeat(MAX_SOURCE)),
        ] {
            assert!(parse(source).is_none(), "{source:.80}");
        }
    }

    #[test]
    fn axes_cover_the_values_and_zero() {
        for (min, max) in [
            (0.0, 4.4),
            (-3.0, 7.0),
            (0.0, 0.0),
            (-1e12, 1e12),
            (0.0, 1e-9),
            (-51.0, 0.0),
        ] {
            let axis = Axis::around(min, max);
            assert!(axis.low <= min, "{axis:?}");
            assert!(axis.tick(axis.steps) >= max - axis.step * 1e-6, "{axis:?}");
            assert!(axis.steps <= 6);
        }
    }

    #[test]
    fn finds_the_nearest_point_past_gaps() -> anyhow::Result<()> {
        let spec = spec(r#"{"type":"line","x":[1,2,3,4],"series":[{"values":[61,false,68,72]}]}"#)?;
        assert_eq!(spec.nearest(-10.0, 400.0), Some(0));
        assert_eq!(spec.nearest(140.0, 400.0), Some(0));
        assert_eq!(spec.nearest(160.0, 400.0), Some(2));
        assert_eq!(spec.nearest(999.0, 400.0), Some(3));
        assert_eq!(spec.readout(2), "3\n68");
        Ok(())
    }

    #[test]
    fn paints_one_bar_per_value() -> anyhow::Result<()> {
        let spec = spec(BARS)?;
        let colors = palette(look());
        let mut list = DrawList::new();
        paint(&spec, None, &colors, Size::new(400.0, HEIGHT), &mut list);
        let grid = usize::from(spec.axis.steps) + 1;
        assert_eq!(list.commands().len(), grid + 3);
        Ok(())
    }

    fn look() -> Look {
        Look {
            hide_emails: false,
            scheme: ColorScheme::Light,
            accent: None,
            weight: TextWeight::default(),
        }
    }

    fn says(ui: &mut Ui, part: &str) -> bool {
        let tree = ui.semantic_tree();
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.name.as_deref().is_some_and(|name| name.contains(part)) {
                    return true;
                }
                stack.extend(node.children.iter().copied());
            }
        }
        false
    }

    fn plot_rect(ui: &mut Ui) -> anyhow::Result<Rect> {
        let tree = ui.semantic_tree();
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.role == Role::Image {
                    return Ok(node.bounds);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        anyhow::bail!("no plot")
    }

    #[test]
    fn hovering_names_the_values_without_moving_the_plot() -> anyhow::Result<()> {
        let mut ui = Ui::new(component(|cx| {
            let source = cx.signal(BARS.to_owned());
            let scheme = cx.signal(look());
            chart(source, scheme)
        }));
        ui.set_viewport(Size::new(640.0, 600.0));
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = view::TextCache::new(graphics::RecordingTextSystem);
        let mut frame = |ui: &mut Ui| {
            ui.update(std::time::Duration::ZERO);
            ui.layout(&mut layout, &mut text);
            let _ = ui.take_frame();
            text.finish_frame();
        };
        frame(&mut ui);
        assert!(!says(&mut ui, "Compile: 38s"));
        let rest = plot_rect(&mut ui)?;
        assert!(rest.size.width > 0.0 && rest.size.height > 0.0);
        let over = Point::new(
            rest.origin.x + rest.size.width * 0.75,
            rest.origin.y + rest.size.height / 2.0,
        );
        ui.handle_event(&WindowEvent::PointerMove(PointerEvent::mouse(over)));
        frame(&mut ui);
        assert!(says(&mut ui, "Compile: 38s"));
        let hovered = plot_rect(&mut ui)?;
        assert_eq!(hovered.origin, rest.origin);
        assert_eq!(hovered.size.height, rest.size.height);

        ui.handle_event(&WindowEvent::PointerMove(PointerEvent::mouse(Point::new(
            1.0, 599.0,
        ))));
        frame(&mut ui);
        assert!(!says(&mut ui, "Compile: 38s"));
        Ok(())
    }
}
