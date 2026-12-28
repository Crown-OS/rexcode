//! Lightweight typesetting of display math.
//!
//! A small subset of LaTeX is laid out with plain views: fractions, roots,
//! superscripts, subscripts, Greek letters and common symbols. The source is
//! untrusted and may still be streaming in, so anything incomplete, unknown or
//! over the limits is shown as written.

use crownui::prelude::*;

use super::theme::{Look, tone};

const MAX_SOURCE: usize = 4 * 1024;
const MAX_DEPTH: usize = 12;
const SIZE: f32 = 16.0;
const MIN_SIZE: f32 = 9.0;
const THIN: char = '\u{2009}';

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    /// Glyphs which share a style.
    Glyphs {
        text: String,
        italic: bool,
    },
    Row(Vec<Node>),
    Fraction(Box<Node>, Box<Node>),
    Root {
        index: Option<Box<Node>>,
        body: Box<Node>,
    },
    Script {
        base: Box<Node>,
        sub: Option<Box<Node>>,
        sup: Option<Box<Node>>,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Until {
    End,
    Brace,
    Bracket,
}

fn glyphs(text: impl Into<String>, italic: bool) -> Node {
    Node::Glyphs {
        text: text.into(),
        italic,
    }
}

/// Appends `node`, joining it to glyphs of the same style.
fn push(row: &mut Vec<Node>, node: Node) {
    if let (
        Some(Node::Glyphs { text, italic }),
        Node::Glyphs {
            text: more,
            italic: same,
        },
    ) = (row.last_mut(), &node)
        && italic == same
    {
        text.push_str(more);
    } else {
        row.push(node);
    }
}

/// A binary operator or relation, spaced only if something precedes it.
fn operator(row: &[Node], symbol: &str) -> Node {
    let binary = match row.last() {
        None => false,
        Some(Node::Glyphs { text, .. }) => !text.ends_with([THIN, '(', '[', '{']),
        Some(_) => true,
    };
    if binary {
        glyphs(format!("{THIN}{symbol}{THIN}"), false)
    } else {
        glyphs(symbol, false)
    }
}

/// Removes what a script attaches to: the last node, or its last glyph.
fn base(row: &mut Vec<Node>) -> Node {
    let Some(mut last) = row.pop() else {
        return glyphs("", false);
    };
    if let Node::Glyphs { text, italic } = &mut last
        && let Some((at, _)) = text.char_indices().next_back()
        && at > 0
    {
        let tail = glyphs(text.split_off(at), *italic);
        row.push(last);
        return tail;
    }
    last
}

fn greek(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        _ => return None,
    })
}

/// Symbols which are spaced as operators.
fn relation(name: &str) -> Option<&'static str> {
    Some(match name {
        "times" => "×",
        "div" => "÷",
        "cdot" => "⋅",
        "pm" => "±",
        "mp" => "∓",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "propto" => "∝",
        "to" | "rightarrow" => "→",
        "leftarrow" => "←",
        "Rightarrow" | "implies" => "⇒",
        "iff" | "Leftrightarrow" => "⇔",
        "mapsto" => "↦",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "cup" => "∪",
        "cap" => "∩",
        _ => return None,
    })
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "infty" => "∞",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "oint" => "∮",
        "partial" => "∂",
        "nabla" => "∇",
        "forall" => "∀",
        "exists" => "∃",
        "emptyset" => "∅",
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "prime" => "′",
        "circ" => "∘",
        "ell" => "ℓ",
        "hbar" => "ℏ",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "quad" => "\u{2003}",
        "qquad" => "\u{2003}\u{2003}",
        _ => return None,
    })
}

/// A character which stands for itself in math.
fn literal_glyph(character: char) -> Node {
    match character {
        ',' => glyphs(format!(",{THIN}"), false),
        '*' => glyphs("∗", false),
        '\'' => glyphs("′", false),
        '~' => glyphs(" ", false),
        // Variables are italic.
        other => glyphs(other, other.is_ascii_alphabetic()),
    }
}

struct Parser<'a> {
    rest: &'a str,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn next(&mut self) -> Option<char> {
        let mut characters = self.rest.chars();
        let next = characters.next();
        self.rest = characters.as_str();
        next
    }

    fn eat(&mut self, wanted: char) -> bool {
        self.rest = self.rest.trim_start();
        let rest = self.rest.strip_prefix(wanted);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    /// The name after a backslash: letters, or else one character.
    fn name(&mut self) -> Option<&'a str> {
        let rest = self.rest;
        let letters = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        let length = match letters {
            0 => rest.chars().next()?.len_utf8(),
            letters => letters,
        };
        self.rest = &rest[length..];
        Some(&rest[..length])
    }

    fn row(&mut self, until: Until) -> Option<Vec<Node>> {
        let mut row = Vec::new();
        loop {
            self.rest = self.rest.trim_start();
            // A line break ends the top level only.
            if until == Until::End && self.rest.starts_with(r"\\") {
                return Some(row);
            }
            let Some(character) = self.next() else {
                return (until == Until::End).then_some(row);
            };
            let node = match character {
                '}' => return (until == Until::Brace).then_some(row),
                ']' if until == Until::Bracket => return Some(row),
                '{' => self.group(Until::Brace)?,
                '^' | '_' => {
                    let script = Box::new(self.argument()?);
                    let (base, mut sub, mut sup) = match base(&mut row) {
                        Node::Script { base, sub, sup } => (base, sub, sup),
                        other => (Box::new(other), None, None),
                    };
                    let slot = if character == '^' { &mut sup } else { &mut sub };
                    if slot.replace(script).is_some() {
                        return None;
                    }
                    row.push(Node::Script { base, sub, sup });
                    continue;
                }
                '\\' => {
                    let name = self.name()?;
                    match relation(name) {
                        Some(symbol) => operator(&row, symbol),
                        None => self.command(name)?,
                    }
                }
                '=' | '+' | '<' | '>' => operator(&row, &character.to_string()),
                '-' => operator(&row, "−"),
                '&' | '#' | '%' | '$' => return None,
                other => literal_glyph(other),
            };
            push(&mut row, node);
        }
    }

    fn group(&mut self, until: Until) -> Option<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let row = self.row(until)?;
        self.depth -= 1;
        Some(Node::Row(row))
    }

    /// A braced group, a command or one character.
    fn argument(&mut self) -> Option<Node> {
        self.rest = self.rest.trim_start();
        match self.next()? {
            '{' => self.group(Until::Brace),
            '\\' => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return None;
                }
                let name = self.name()?;
                let node = match relation(name) {
                    Some(symbol) => glyphs(symbol, false),
                    None => self.command(name)?,
                };
                self.depth -= 1;
                Some(node)
            }
            '}' | '^' | '_' | '&' | '#' | '%' | '$' => None,
            other => Some(literal_glyph(other)),
        }
    }

    /// Braced text which is taken literally.
    fn literal(&mut self) -> Option<&'a str> {
        if !self.eat('{') {
            return None;
        }
        let (text, rest) = self.rest.split_once('}')?;
        self.rest = rest;
        (!text.contains(['{', '\\', '$'])).then_some(text)
    }

    fn command(&mut self, name: &str) -> Option<Node> {
        if let Some(letter) = greek(name) {
            return Some(glyphs(letter, name.starts_with(char::is_lowercase)));
        }
        if let Some(symbol) = symbol(name) {
            return Some(glyphs(symbol, false));
        }
        Some(match name {
            "frac" | "dfrac" | "tfrac" => {
                let above = self.argument()?;
                Node::Fraction(Box::new(above), Box::new(self.argument()?))
            }
            "sqrt" => {
                let index = if self.eat('[') {
                    Some(Box::new(self.group(Until::Bracket)?))
                } else {
                    None
                };
                let body = Box::new(self.argument()?);
                Node::Root { index, body }
            }
            "text" | "mathrm" | "mathbf" | "textbf" | "operatorname" => {
                glyphs(self.literal()?, false)
            }
            // Delimiters are shown at their natural size.
            "left" | "right" => {
                self.rest = self.rest.trim_start();
                match self.next()? {
                    '.' => glyphs("", false),
                    mark @ ('(' | ')' | '[' | ']' | '|') => glyphs(mark, false),
                    '\\' => match self.name()? {
                        mark @ ("{" | "}") => glyphs(mark, false),
                        "|" => glyphs("‖", false),
                        mark => glyphs(symbol(mark)?, false),
                    },
                    _ => return None,
                }
            }
            "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "sinh" | "cosh" | "tanh" | "arcsin"
            | "arccos" | "arctan" | "log" | "ln" | "exp" | "lim" | "max" | "min" | "sup"
            | "inf" | "det" | "gcd" => glyphs(format!("{name}{THIN}"), false),
            "{" | "}" | "%" | "$" | "&" | "#" | "_" => glyphs(name, false),
            "|" => glyphs("‖", false),
            "," | ":" | ";" => glyphs(THIN, false),
            " " => glyphs(" ", false),
            "!" => glyphs("", false),
            _ => return None,
        })
    }
}

/// The lines of a formula, or `None` if it cannot be typeset.
fn parse(tex: &str) -> Option<Vec<Node>> {
    if tex.len() > MAX_SOURCE || tex.trim().is_empty() {
        return None;
    }
    let mut parser = Parser {
        rest: tex,
        depth: 0,
    };
    let mut lines = Vec::new();
    loop {
        lines.push(Node::Row(parser.row(Until::End)?));
        match parser.rest.strip_prefix(r"\\") {
            Some(rest) => parser.rest = rest,
            None => return Some(lines),
        }
    }
}

/// The TeX between the `$$` delimiters of a complete block.
fn delimited(source: &str) -> Option<&str> {
    let tex = source.trim().strip_prefix("$$")?.strip_suffix("$$")?;
    Some(tex.trim())
}

fn node_view(node: &Node, size: f32, look: Signal<Look>) -> AnyView {
    let small = (size * 0.72).max(MIN_SIZE);
    let rule = move || {
        vstack(())
            .h(1.0)
            .shrink(0.0)
            .bg(tone(look, |palette| palette.text))
    };
    let centered = |node: &Node| hstack(node_view(node, size, look)).justify_center();
    match node {
        Node::Glyphs {
            text: shown,
            italic,
        } => {
            let shown = text(shown.clone()).text_size(size);
            if *italic {
                shown.italic().boxed()
            } else {
                shown.boxed()
            }
        }
        Node::Row(nodes) => {
            let views = nodes.iter().map(|node| node_view(node, size, look));
            hstack(views.collect::<Vec<_>>()).items_center().boxed()
        }
        Node::Fraction(above, below) => vstack((centered(above), rule(), centered(below)))
            .items_stretch()
            .px(3.0)
            .boxed(),
        Node::Root { index, body } => hstack((
            index.as_deref().map(|index| node_view(index, small, look)),
            text("√").text_size(size * 1.2),
            vstack((rule(), node_view(body, size, look))).items_stretch(),
        ))
        .items_center()
        .boxed(),
        Node::Script { base, sub, sup } => {
            // An empty slot keeps the other script raised or lowered.
            let slot = |script: &Option<Box<Node>>| match script {
                Some(script) => node_view(script, small, look),
                None => vstack(()).h(small).boxed(),
            };
            hstack((
                node_view(base, size, look),
                vstack((slot(sup), slot(sub))).items_start(),
            ))
            .items_center()
            .boxed()
        }
    }
}

/// Display math. `source` is the body of a `math` fence if `fenced`, and
/// otherwise a block with its `$$` delimiters.
pub(super) fn math(source: Signal<String>, fenced: bool, look: Signal<Look>) -> impl View {
    keyed(
        move |runtime| {
            source.with(runtime, |source| {
                let tex = if fenced {
                    Some(source.trim())
                } else {
                    delimited(source)
                };
                tex.and_then(|tex| Some((tex.to_owned(), parse(tex)?)))
            })
        },
        move |_, formula| match formula {
            Some((tex, lines)) => {
                let lines = lines.iter().map(|line| node_view(line, SIZE, look));
                vstack(lines.collect::<Vec<_>>())
                    .items_start()
                    .gap(6.0)
                    .pt(8.0)
                    .pb(4.0)
                    .shrink(0.0)
                    .overflow_scroll()
                    .on_scroll(|_, event| event.stop_propagation())
                    .role(Role::Image)
                    .label(tex)
                    .boxed()
            }
            None => {
                let raw = text(bind(move |runtime| source.get(runtime))).leading(1.4);
                if fenced {
                    vstack(raw.font_family("monospace").text_size(13.0))
                        .items_stretch()
                        .px(10.0)
                        .pt(8.0)
                        .bg(tone(look, |palette| palette.window))
                        .boxed()
                } else {
                    vstack(raw).items_stretch().pt(8.0).boxed()
                }
            }
        },
    )
    .items_stretch()
}

#[cfg(test)]
mod tests {
    use crownui::ext::Ui;

    use super::*;
    use crate::ui::theme::preferences::TextWeight;

    fn flat(node: &Node) -> String {
        match node {
            Node::Glyphs { text, .. } => text.replace(THIN, " "),
            Node::Row(nodes) => nodes.iter().map(flat).collect(),
            Node::Fraction(above, below) => format!("frac({},{})", flat(above), flat(below)),
            Node::Root { index, body } => {
                let index = index.as_deref().map(flat).unwrap_or_default();
                format!("root({index},{})", flat(body))
            }
            Node::Script { base, sub, sup } => {
                let part = |part: &Option<Box<Node>>| part.as_deref().map(flat).unwrap_or_default();
                format!("script({},{},{})", flat(base), part(sub), part(sup))
            }
        }
    }

    fn typeset(tex: &str) -> Option<Vec<String>> {
        parse(tex).map(|lines| lines.iter().map(flat).collect())
    }

    #[test]
    fn reads_fractions_roots_scripts_and_greek() {
        for (tex, expected) in [
            (r"\frac{a}{b}", "frac(a,b)"),
            (r"\frac12", "frac(1,2)"),
            (r"\sqrt[3]{x+1}", "root(3,x + 1)"),
            (r"ab_i^2", "ascript(b,i,2)"),
            (r"\alpha + \Omega \leq -1", "α + Ω ≤ −1"),
            (r"\sum_{n=1}^{\infty} n", "script(∑,n = 1,∞)n"),
            (r"\left( x \right)", "(x)"),
        ] {
            assert_eq!(typeset(tex), Some(vec![expected.to_owned()]), "{tex}");
        }
        assert_eq!(
            typeset(r"a \\ \{x\}"),
            Some(vec!["a".to_owned(), "{x}".to_owned()])
        );
    }

    #[test]
    fn what_cannot_be_typeset_is_refused() {
        let deep = format!("{}x{}", "{".repeat(100), "}".repeat(100));
        let chained = r"\sqrt".repeat(500);
        let long = "x".repeat(MAX_SOURCE + 1);
        for tex in [
            "",
            r"\nosuch{y}",
            r"\frac{1}{",
            "a}",
            "x^",
            "x^1^2",
            "a & b",
            r"\begin{pmatrix} a \end{pmatrix}",
            r"{a \\ b}",
            &deep,
            &chained,
            &long,
        ] {
            assert_eq!(typeset(tex), None, "{tex:.60}");
        }
        assert_eq!(delimited("$$x$$"), Some("x"));
        assert_eq!(delimited("$$x"), None);
        assert_eq!(delimited("$$"), None);
    }

    /// The accessible names under the root.
    fn names(ui: &mut Ui) -> Vec<String> {
        let tree = ui.semantic_tree();
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        let mut names = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                names.extend(node.name.as_deref().map(str::to_owned));
                stack.extend(node.children.iter().copied());
            }
        }
        names
    }

    #[test]
    fn a_formula_is_labelled_with_its_tex_and_the_rest_shows_as_written() {
        for (source, shown) in [
            (r"$$\frac{a}{b}$$", r"\frac{a}{b}"),
            (r"$$\nosuch$$", r"$$\nosuch$$"),
        ] {
            let mut ui = Ui::new(component(move |cx| {
                let source = cx.signal(source.to_owned());
                let look = cx.signal(Look {
                    hide_emails: false,
                    scheme: ColorScheme::Light,
                    accent: None,
                    weight: TextWeight::default(),
                });
                math(source, false, look)
            }));
            ui.update(std::time::Duration::ZERO);
            assert!(names(&mut ui).iter().any(|name| name == shown), "{source}");
        }
    }
}
