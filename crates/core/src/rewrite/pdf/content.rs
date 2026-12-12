//! Content streams: the checks before redacting a page, the removal of the
//! glyphs of the values (and of everything that is not drawn safely), and
//! the black bars.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use pdf_extract::content::{Content, Operation};
use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use super::build::Builder;
use super::fonts::{Font, font};
use super::objects::{
    dict_at, has_string, inherited, name_at, number, operations, resolve, stream_bytes,
};
use super::read::{PageMarks, PageText};
use super::{MarkdownReason, Removed};

/// Operators copied as they are, as long as they hold no string. Text
/// showing, `Do` and inline images are handled apart; marked content
/// (`BMC`, `BDC`, `EMC`, `MP`, `DP`), whose properties can repeat the text
/// (`ActualText`, `Alt`), and unknown operators are dropped.
const KEPT: &[&str] = &[
    "b", "B", "b*", "B*", "BX", "c", "cm", "CS", "cs", "d", "d0", "d1", "EX", "f", "F", "f*", "G",
    "g", "gs", "h", "i", "j", "J", "K", "k", "l", "m", "M", "n", "q", "Q", "re", "RG", "rg", "ri",
    "s", "S", "SC", "sc", "SCN", "scn", "sh", "v", "w", "W", "W*", "y", "BT", "ET", "Tc", "Tw",
    "Tz", "TL", "Tf", "Tr", "Ts", "Td", "TD", "Tm", "T*",
];

/// Part of a bar below the baseline and above it, in font sizes.
const BAR_BELOW: f64 = 0.2;
const BAR_ABOVE: f64 = 0.8;

/// A page checked and ready to be redacted.
pub(super) struct Plan<'a> {
    ops: Vec<Operation>,
    /// The page's resources in the original.
    resources: Option<&'a Dictionary>,
    /// Its resources for the output.
    pub new_resources: Dictionary,
    fonts: HashMap<Vec<u8>, Font>,
}

/// Checks a page and copies its resources. Fails with the reason the page
/// cannot be redacted safely.
pub(super) fn plan<'a>(
    doc: &'a Document,
    page: ObjectId,
    builder: &mut Builder<'a>,
) -> Result<Plan<'a>, MarkdownReason> {
    let dict = doc
        .get_dictionary(page)
        .map_err(|_| MarkdownReason::Mismatch)?;
    // The same bytes as `Document::get_page_content`, which the extractor
    // reads, unless a stream cannot be decoded.
    let mut bytes = Vec::new();
    for id in doc.get_page_contents(page) {
        if let Ok(stream) = doc.get_object(id).and_then(Object::as_stream) {
            bytes.extend(stream_bytes(stream)?);
            bytes.push(b'\n');
        }
    }
    let ops = operations(&bytes)?;
    let resources = inherited(doc, dict, b"Resources").and_then(|o| o.as_dict().ok());
    let new_resources = match resources {
        Some(resources) => builder.resources(resources, &used(doc, &ops, Some(resources))?)?,
        None => Dictionary::new(),
    };
    let fonts = text_fonts(doc, &ops, resources)?;
    Ok(Plan {
        ops,
        resources,
        new_resources,
        fonts,
    })
}

/// The fonts text is shown with, checked. Text drawn with `'` or `"` (not
/// read by the extractor) fails, and so does a page whose text is all
/// invisible (render mode 3 or 7): the hidden text layer of a scanned page,
/// whose image would be copied unredacted.
fn text_fonts(
    doc: &Document,
    ops: &[Operation],
    resources: Option<&Dictionary>,
) -> Result<HashMap<Vec<u8>, Font>, MarkdownReason> {
    let mut fonts = HashMap::new();
    let mut current: Option<Vec<u8>> = None;
    let mut invisible = false;
    let mut stack = Vec::new();
    let (mut shown, mut visible) = (0usize, 0usize);
    for op in ops {
        match op.operator.as_str() {
            "'" | "\"" => return Err(MarkdownReason::TextOperator),
            "q" => stack.push((current.clone(), invisible)),
            "Q" => {
                if let Some((font, mode)) = stack.pop() {
                    current = font;
                    invisible = mode;
                }
            }
            "Tf" => {
                current = op
                    .operands
                    .first()
                    .and_then(|o| o.as_name().ok())
                    .map(<[u8]>::to_vec);
            }
            "Tr" => {
                if let Some(mode) = op.operands.first().and_then(number) {
                    invisible = mode == 3.0 || mode == 7.0;
                }
            }
            "Tj" | "TJ" => {
                shown += 1;
                if !invisible {
                    visible += 1;
                }
                // Without a font the extractor fails on the page, which is
                // then a mismatch.
                if let Some(name) = &current
                    && !fonts.contains_key(name)
                {
                    let dict = resources
                        .and_then(|r| dict_at(doc, r, b"Font"))
                        .and_then(|f| dict_at(doc, f, name))
                        .ok_or(MarkdownReason::Mismatch)?;
                    fonts.insert(name.clone(), font(doc, dict)?);
                }
            }
            _ => {}
        }
    }
    if shown > 0 && visible == 0 {
        return Err(MarkdownReason::ScannedPages);
    }
    Ok(fonts)
}

/// The new content of a page: its operations without the removed glyphs,
/// images and marked content, wrapped in `q … Q`, and the bars on top.
pub(super) fn rewrite(
    doc: &Document,
    plan: &Plan<'_>,
    page: &PageText,
    marks: &PageMarks,
    builder: &mut Builder<'_>,
) -> Result<Vec<u8>, MarkdownReason> {
    let mut walk = Walk {
        doc,
        plan,
        page,
        marks,
        state: State::default(),
        stack: Vec::new(),
        tm: Matrix::IDENTITY,
        tlm: Matrix::IDENTITY,
        string: 0,
        bars: Bars::default(),
        out: Vec::with_capacity(plan.ops.len()),
        images: 0,
        others: 0,
    };
    for op in &plan.ops {
        walk.op(op)?;
    }
    if walk.string != page.strings.len() {
        return Err(MarkdownReason::Mismatch);
    }
    walk.bars.cut();
    builder.count(Removed::Images, walk.images);
    builder.count(Removed::OtherParts, walk.others);

    let body = Content {
        operations: walk.out,
    }
    .encode()
    .map_err(|_| MarkdownReason::Mismatch)?;
    let mut content = b"q\n".to_vec();
    content.extend_from_slice(&body);
    for _ in 0..=walk.stack.len() {
        content.extend_from_slice(b"\nQ");
    }
    content.extend_from_slice(walk.bars.draw()?.as_bytes());
    Ok(content)
}

/// The operations of a Form XObject or tiling pattern for the output:
/// without images and marked content. Text in it fails, because the
/// extractor's text of a page does not say where it comes from.
pub(super) fn clean_drawing(
    doc: &Document,
    ops: &[Operation],
    resources: Option<&Dictionary>,
    builder: &mut Builder<'_>,
) -> Result<Vec<Operation>, MarkdownReason> {
    let mut out = Vec::with_capacity(ops.len());
    for op in ops {
        match op.operator.as_str() {
            "Tj" | "TJ" | "'" | "\"" => return Err(MarkdownReason::FormXObject),
            "BI" => builder.count(Removed::Images, 1),
            "Do" => match xobject(doc, resources, op) {
                XObject::Form => out.push(op.clone()),
                XObject::Image => builder.count(Removed::Images, 1),
                XObject::Other => builder.count(Removed::OtherParts, 1),
                XObject::Missing => {}
            },
            name if KEPT.contains(&name) && !op.operands.iter().any(has_string) => {
                out.push(op.clone());
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The resources a content stream selects by name, per resource category
/// (`Font`, `XObject`…).
#[derive(Debug, Default)]
pub(super) struct Used(HashMap<&'static [u8], HashSet<Vec<u8>>>);

impl Used {
    pub fn has(&self, category: &[u8], name: &[u8]) -> bool {
        self.0
            .get(category)
            .is_some_and(|names| names.contains(name))
    }

    fn add(&mut self, category: &'static [u8], name: Option<&Object>) {
        if let Some(Ok(name)) = name.map(Object::as_name) {
            self.0.entry(category).or_default().insert(name.to_vec());
        }
    }
}

/// The resources `ops` select from `resources`, including those of the Form
/// XObjects and tiling patterns they draw that have no resources of their
/// own (and so draw with these).
pub(super) fn used(
    doc: &Document,
    ops: &[Operation],
    resources: Option<&Dictionary>,
) -> Result<Used, MarkdownReason> {
    let mut used = Used::default();
    let mut seen = HashSet::new();
    let mut pending = used.scan(doc, ops, resources);
    while let Some(id) = pending.pop() {
        let Ok(stream) = doc.get_object(id).and_then(Object::as_stream) else {
            continue;
        };
        if is_drawing(doc, stream) && !stream.dict.has(b"Resources") && seen.insert(id) {
            let ops = operations(&stream_bytes(stream)?)?;
            pending.extend(used.scan(doc, &ops, resources));
        }
    }
    Ok(used)
}

/// A Form XObject or a tiling pattern: a stream of content. Images and
/// shadings are streams of data, never read as content.
fn is_drawing(doc: &Document, stream: &Stream) -> bool {
    name_at(doc, &stream.dict, b"Subtype") == Some(b"Form")
        || stream
            .dict
            .get(b"PatternType")
            .ok()
            .and_then(|t| number(resolve(doc, t)))
            == Some(1.)
}

impl Used {
    /// Adds what `ops` select; returns the objects `Do` and `scn` select by
    /// reference, which may be drawings.
    fn scan(
        &mut self,
        doc: &Document,
        ops: &[Operation],
        resources: Option<&Dictionary>,
    ) -> Vec<ObjectId> {
        let mut selected = Vec::new();
        for op in ops {
            let (category, name): (&'static [u8], _) = match op.operator.as_str() {
                "Tf" => (b"Font", op.operands.first()),
                "gs" => (b"ExtGState", op.operands.first()),
                "CS" | "cs" => (b"ColorSpace", op.operands.first()),
                "SCN" | "scn" => (b"Pattern", op.operands.last()),
                "sh" => (b"Shading", op.operands.first()),
                "Do" => (b"XObject", op.operands.first()),
                _ => continue,
            };
            self.add(category, name);
            let entry = name.and_then(|n| n.as_name().ok()).and_then(|n| {
                resources
                    .and_then(|r| dict_at(doc, r, category))
                    .and_then(|entries| entries.get(n).ok())
            });
            if let Some(Object::Reference(id)) = entry
                && matches!(category, b"XObject" | b"Pattern")
            {
                selected.push(*id);
            }
        }
        selected
    }
}

enum XObject {
    Form,
    Image,
    Other,
    Missing,
}

/// What a `Do` draws.
fn xobject(doc: &Document, resources: Option<&Dictionary>, op: &Operation) -> XObject {
    let stream = op
        .operands
        .first()
        .and_then(|o| o.as_name().ok())
        .and_then(|name| {
            resources
                .and_then(|r| dict_at(doc, r, b"XObject"))
                .and_then(|x| x.get(name).ok())
        })
        .and_then(|o| resolve(doc, o).as_stream().ok());
    match stream.map(|s| name_at(doc, &s.dict, b"Subtype")) {
        None => XObject::Missing,
        Some(Some(b"Form")) => XObject::Form,
        Some(Some(b"Image")) => XObject::Image,
        Some(_) => XObject::Other,
    }
}

/// The graphics state that matters for text positions.
#[derive(Debug, Clone)]
struct State {
    ctm: Matrix,
    font: Option<Vec<u8>>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    scale: f64,
    leading: f64,
    rise: f64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            ctm: Matrix::IDENTITY,
            font: None,
            size: 0.,
            char_spacing: 0.,
            word_spacing: 0.,
            scale: 1.,
            leading: 0.,
            rise: 0.,
        }
    }
}

/// A piece of a rewritten shown string.
enum Piece {
    Text(Vec<u8>),
    /// A `TJ` adjustment, in thousandths of the font size.
    Shift(f64),
}

/// Walks a page's operations like a viewer, tracking where each glyph is.
struct Walk<'w, 'a> {
    doc: &'w Document,
    plan: &'w Plan<'a>,
    page: &'w PageText,
    marks: &'w PageMarks,
    state: State,
    stack: Vec<State>,
    tm: Matrix,
    tlm: Matrix,
    /// Index of the next shown string.
    string: usize,
    bars: Bars,
    out: Vec<Operation>,
    images: usize,
    others: usize,
}

impl Walk<'_, '_> {
    fn op(&mut self, op: &Operation) -> Result<(), MarkdownReason> {
        let num = |i: usize| {
            op.operands
                .get(i)
                .and_then(number)
                .ok_or(MarkdownReason::Mismatch)
        };
        match op.operator.as_str() {
            "q" => self.stack.push(self.state.clone()),
            "Q" => match self.stack.pop() {
                Some(state) => self.state = state,
                // An unmatched `Q` would close the wrapping `q`.
                None => return Ok(()),
            },
            "cm" => self.state.ctm = matrix(op)?.then(self.state.ctm),
            "BT" | "ET" => {
                self.tm = Matrix::IDENTITY;
                self.tlm = Matrix::IDENTITY;
            }
            "Tc" => self.state.char_spacing = num(0)?,
            "Tw" => self.state.word_spacing = num(0)?,
            "Tz" => self.state.scale = num(0)? / 100.,
            "TL" => self.state.leading = num(0)?,
            "Ts" => self.state.rise = num(0)?,
            "Tf" => {
                self.state.font = op
                    .operands
                    .first()
                    .and_then(|o| o.as_name().ok())
                    .map(<[u8]>::to_vec);
                self.state.size = num(1)?;
            }
            "Tm" => {
                self.tlm = matrix(op)?;
                self.tm = self.tlm;
            }
            "Td" | "TD" => {
                let (tx, ty) = (num(0)?, num(1)?);
                if op.operator == "TD" {
                    self.state.leading = -ty;
                }
                self.tlm = Matrix::translate(tx, ty).then(self.tlm);
                self.tm = self.tlm;
            }
            "T*" => {
                self.tlm = Matrix::translate(0., -self.state.leading).then(self.tlm);
                self.tm = self.tlm;
            }
            "Tj" => {
                let Some(Object::String(bytes, format)) = op.operands.first() else {
                    return Err(MarkdownReason::Mismatch);
                };
                let pieces = self.show(bytes)?;
                if pieces.iter().all(|p| matches!(p, Piece::Text(_))) {
                    // Only the operand the extractor reads: a viewer could
                    // draw any other one.
                    let string = Object::String(bytes.clone(), *format);
                    self.out.push(Operation::new("Tj", vec![string]));
                } else {
                    let array = pieces_to_objects(pieces, *format);
                    self.out
                        .push(Operation::new("TJ", vec![Object::Array(array)]));
                }
                return Ok(());
            }
            "TJ" => {
                let Some(Object::Array(items)) = op.operands.first() else {
                    // The extractor ignores it; so does the output.
                    return Ok(());
                };
                let mut array = Vec::with_capacity(items.len());
                let mut changed = false;
                for item in items {
                    match item {
                        Object::String(bytes, format) => {
                            let pieces = self.show(bytes)?;
                            changed |= pieces.iter().any(|p| matches!(p, Piece::Shift(_)));
                            array.extend(pieces_to_objects(pieces, *format));
                        }
                        Object::Integer(_) | Object::Real(_) => {
                            let n = number(item).unwrap_or(0.);
                            let tx = self.state.scale * (-n / 1000. * self.state.size);
                            self.tm = Matrix::translate(tx, 0.).then(self.tm);
                            array.push(item.clone());
                        }
                        _ => changed = true,
                    }
                }
                if changed {
                    self.out.push(Operation::new(
                        "TJ",
                        vec![Object::Array(merge_shifts(array))],
                    ));
                } else {
                    self.out
                        .push(Operation::new("TJ", vec![Object::Array(items.clone())]));
                }
                return Ok(());
            }
            "BI" => {
                self.images += 1;
                return Ok(());
            }
            "Do" => {
                match xobject(self.doc, self.plan.resources, op) {
                    XObject::Form => self.out.push(op.clone()),
                    XObject::Image => self.images += 1,
                    XObject::Other => self.others += 1,
                    XObject::Missing => {}
                }
                return Ok(());
            }
            _ => {}
        }
        if KEPT.contains(&op.operator.as_str()) && !op.operands.iter().any(has_string) {
            self.out.push(op.clone());
        }
        Ok(())
    }

    /// Shows one string: moves the text position past each glyph, draws a
    /// bar over the removed ones and replaces them with an adjustment of
    /// the same advance, so the glyphs after them do not move.
    fn show(&mut self, bytes: &[u8]) -> Result<Vec<Piece>, MarkdownReason> {
        let index = self.string;
        self.string += 1;
        let codes = self
            .page
            .strings
            .get(index)
            .ok_or(MarkdownReason::Mismatch)?;
        let removed = self
            .marks
            .removed
            .get(index)
            .ok_or(MarkdownReason::Mismatch)?;
        let visible = self
            .marks
            .visible
            .get(index)
            .ok_or(MarkdownReason::Mismatch)?;
        let font = self
            .state
            .font
            .as_ref()
            .and_then(|name| self.plan.fonts.get(name))
            .ok_or(MarkdownReason::Mismatch)?;
        let len = font.code_len();
        if !bytes.len().is_multiple_of(len) {
            return Err(MarkdownReason::Font);
        }
        if bytes.len() / len != codes.len() {
            return Err(MarkdownReason::Mismatch);
        }
        let state = &self.state;
        let mut pieces: Vec<Piece> = Vec::new();
        for (k, chunk) in bytes.chunks(len).enumerate() {
            let code = chunk.iter().fold(0u32, |acc, b| acc << 8 | u32::from(*b));
            let width = font.width(code).unwrap_or(codes[k].width);
            let mut spacing = state.char_spacing;
            if len == 1 && code == 32 {
                spacing += state.word_spacing;
            }
            let advance = width * state.size + spacing;
            if removed[k] {
                let trm = Matrix([state.scale, 0., 0., 1., 0., state.rise])
                    .then(self.tm)
                    .then(state.ctm);
                self.bars.add(trm, width * state.size, state.size);
                let shift = if state.size == 0. {
                    if advance != 0. {
                        return Err(MarkdownReason::Mismatch);
                    }
                    0.
                } else {
                    -advance * 1000. / state.size
                };
                match pieces.last_mut() {
                    Some(Piece::Shift(s)) => *s += shift,
                    _ => pieces.push(Piece::Shift(shift)),
                }
            } else {
                if visible[k] {
                    self.bars.cut();
                }
                match pieces.last_mut() {
                    Some(Piece::Text(t)) => t.extend_from_slice(chunk),
                    _ => pieces.push(Piece::Text(chunk.to_vec())),
                }
            }
            self.tm = Matrix::translate(state.scale * advance, 0.).then(self.tm);
        }
        if pieces
            .iter()
            .any(|p| matches!(p, Piece::Shift(s) if !s.is_finite()))
        {
            return Err(MarkdownReason::Mismatch);
        }
        Ok(pieces)
    }
}

fn pieces_to_objects(pieces: Vec<Piece>, format: StringFormat) -> Vec<Object> {
    pieces
        .into_iter()
        .map(|p| match p {
            Piece::Text(bytes) => Object::String(bytes, format),
            Piece::Shift(n) => Object::Real(n as f32),
        })
        .collect()
}

/// Adds up adjacent numbers of a `TJ` array (removed glyphs next to the
/// original kerning).
fn merge_shifts(items: Vec<Object>) -> Vec<Object> {
    let mut out: Vec<Object> = Vec::with_capacity(items.len());
    for item in items {
        let n = number(&item);
        if let (Some(n), Some(last)) = (n, out.last_mut())
            && let Some(prev) = number(last)
        {
            *last = Object::Real((prev + n) as f32);
            continue;
        }
        match item {
            Object::String(..) | Object::Integer(_) | Object::Real(_) => out.push(item),
            _ => {}
        }
    }
    out
}

fn matrix(op: &Operation) -> Result<Matrix, MarkdownReason> {
    let mut m = [0.; 6];
    for (i, slot) in m.iter_mut().enumerate() {
        *slot = op
            .operands
            .get(i)
            .and_then(number)
            .ok_or(MarkdownReason::Mismatch)?;
    }
    Ok(Matrix(m))
}

/// A PDF matrix `[a b c d e f]`, applied to row vectors.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Matrix([f64; 6]);

impl Matrix {
    const IDENTITY: Self = Self([1., 0., 0., 1., 0., 0.]);

    fn translate(x: f64, y: f64) -> Self {
        Self([1., 0., 0., 1., x, y])
    }

    /// `self` followed by `other`.
    fn then(self, other: Self) -> Self {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = other.0;
        Self([
            a * a2 + b * c2,
            a * b2 + b * d2,
            c * a2 + d * c2,
            c * b2 + d * d2,
            e * a2 + f * c2 + e2,
            e * b2 + f * d2 + f2,
        ])
    }

    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (x * a + y * c + e, x * b + y * d + f)
    }
}

/// The bars of a page: one per run of removed glyphs on the same line.
#[derive(Default)]
struct Bars {
    done: Vec<[(f64, f64); 4]>,
    run: Option<Run>,
}

/// Removed glyphs one after the other on one line.
struct Run {
    origin: (f64, f64),
    /// Unit vector along the baseline.
    direction: (f64, f64),
    /// Length of one font size across the baseline.
    height: f64,
    /// Below and above the baseline at the start of the first glyph.
    start: [(f64, f64); 2],
    /// Below and above the baseline at the end of the last glyph.
    end: [(f64, f64); 2],
}

impl Bars {
    /// Adds a removed glyph whose text rendering matrix (without the font
    /// size) is `trm` and whose width in text space is `width`.
    fn add(&mut self, trm: Matrix, width: f64, size: f64) {
        let (below, above) = (-BAR_BELOW * size, BAR_ABOVE * size);
        let origin = trm.apply(0., 0.);
        let start = [trm.apply(0., below), trm.apply(0., above)];
        let end = [trm.apply(width, below), trm.apply(width, above)];
        let [a, b, c, d, ..] = trm.0;
        let length = a.hypot(b);
        let direction = if length > 0. {
            (a / length, b / length)
        } else {
            (0., 0.)
        };
        let height = size.abs() * c.hypot(d);
        if let Some(run) = &mut self.run {
            let cross = run.direction.0 * direction.1 - run.direction.1 * direction.0;
            let dot = run.direction.0 * direction.0 + run.direction.1 * direction.1;
            let (dx, dy) = (origin.0 - run.origin.0, origin.1 - run.origin.1);
            let across = (run.direction.0 * dy - run.direction.1 * dx).abs();
            if cross.abs() < 0.01 && dot > 0. && across <= 0.5 * run.height {
                run.end = end;
                return;
            }
        }
        self.cut();
        self.run = Some(Run {
            origin,
            direction,
            height,
            start,
            end,
        });
    }

    /// Ends the current bar.
    fn cut(&mut self) {
        if let Some(run) = self.run.take() {
            self.done
                .push([run.start[0], run.end[0], run.end[1], run.start[1]]);
        }
    }

    /// The drawing of the bars, in the page's default space.
    fn draw(&self) -> Result<String, MarkdownReason> {
        if self.done.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::from("\nq 0 g\n");
        for bar in &self.done {
            for (i, (x, y)) in bar.iter().enumerate() {
                if !x.is_finite() || !y.is_finite() {
                    return Err(MarkdownReason::Mismatch);
                }
                let op = if i == 0 { "m" } else { "l" };
                let _ = write!(out, "{x:.4} {y:.4} {op} ");
            }
            out.push_str("h f\n");
        }
        out.push('Q');
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_compose_like_pdf() {
        let scale = Matrix([2., 0., 0., 2., 0., 0.]);
        let moved = Matrix::translate(10., 5.).then(scale);
        assert_eq!(moved.apply(1., 1.), (22., 12.));
    }

    #[test]
    fn glyphs_on_one_line_share_a_bar_and_a_new_line_starts_another() {
        let mut bars = Bars::default();
        bars.add(Matrix::translate(10., 100.), 5., 10.);
        bars.add(Matrix::translate(15., 100.), 5., 10.);
        bars.add(Matrix::translate(10., 80.), 5., 10.);
        bars.cut();
        assert_eq!(bars.done.len(), 2);
        assert_eq!(
            bars.done[0],
            [(10., 98.), (20., 98.), (20., 108.), (10., 108.)]
        );
    }

    #[test]
    fn adjacent_adjustments_are_added_up() {
        let merged = merge_shifts(vec![
            Object::Real(-100.),
            Object::Integer(20),
            Object::String(b"a".to_vec(), StringFormat::Literal),
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(number(&merged[0]), Some(-80.));
    }
}
