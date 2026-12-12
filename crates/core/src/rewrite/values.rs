//! Values kept in a rewritten .docx outside its text: attributes of the
//! layout parts (styles, numbering, fonts, theme, settings), field
//! instructions and drawing positions. Nemo never analyzes them, so a value
//! survives only if it is a number, an enumerated keyword, an id Nemo
//! generated, or a name in one of the allow-lists compiled here:
//!
//! - style ids become generated ids (`NemoStyle1`…), the same in every part;
//! - style names stay when they are Word built-in names, else `Style N`;
//! - font names stay when they are common system or Office fonts, else they
//!   become, the same everywhere, the generic font of their family;
//! - list number texts keep only their placeholders (`%1`) and symbols;
//! - theme names stay when they are Office theme names, else `Office`;
//! - field instructions keep keywords, switches and generated bookmarks;
//!   date and number pictures keep only their format characters.

use std::collections::HashMap;
use std::sync::LazyLock;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use regex::Regex;

/// Elements whose `w:val` is a style id.
pub(super) const STYLE_REFERENCES: &[&str] = &[
    "basedOn",
    "next",
    "link",
    "pStyle",
    "rStyle",
    "tblStyle",
    "numStyleLink",
    "styleLink",
    "clickAndTypeStyle",
    "defaultTableStyle",
];

/// DrawingML elements whose `typeface` is a font name.
pub(super) const THEME_FONTS: &[&str] = &["latin", "ea", "cs", "font", "sym", "buFont"];

/// Word's built-in style names, as written in `w:name` (always in English,
/// whatever the language of Word), lower-cased. Numbered families (`heading
/// 1`…, `toc 1`…, table styles) are matched by [`BUILT_IN_STYLE_FAMILIES`].
/// Source: the built-in styles of ECMA-376 Part 1, §17.7.4, and the names
/// Word writes for its style gallery.
const BUILT_IN_STYLES: &[&str] = &[
    "normal",
    "normal indent",
    "normal (web)",
    "normal table",
    "table normal",
    "default paragraph font",
    "no list",
    "no spacing",
    "title",
    "subtitle",
    "header",
    "footer",
    "caption",
    "footnote text",
    "footnote reference",
    "endnote text",
    "endnote reference",
    "annotation text",
    "annotation reference",
    "annotation subject",
    "comment text",
    "comment reference",
    "comment subject",
    "index heading",
    "table of figures",
    "table of authorities",
    "toa heading",
    "toc heading",
    "envelope address",
    "envelope return",
    "line number",
    "page number",
    "macro",
    "list",
    "list bullet",
    "list number",
    "list continue",
    "list paragraph",
    "closing",
    "signature",
    "salutation",
    "date",
    "body text",
    "body text 2",
    "body text 3",
    "body text indent",
    "body text indent 2",
    "body text indent 3",
    "body text first indent",
    "body text first indent 2",
    "message header",
    "note heading",
    "block text",
    "plain text",
    "e-mail signature",
    "document map",
    "balloon text",
    "hyperlink",
    "followedhyperlink",
    "strong",
    "emphasis",
    "subtle emphasis",
    "intense emphasis",
    "subtle reference",
    "intense reference",
    "book title",
    "quote",
    "intense quote",
    "placeholder text",
    "revision",
    "bibliography",
    "mention",
    "unresolved mention",
    "smart hyperlink",
    "smart link",
    "hashtag",
    "table grid",
    "table grid light",
    "grid table light",
    "html top of form",
    "html bottom of form",
    "html acronym",
    "html address",
    "html cite",
    "html code",
    "html definition",
    "html keyboard",
    "html preformatted",
    "html sample",
    "html typewriter",
    "html variable",
    "article / section",
    "1 / a / i",
    "1 / 1.1 / 1.1.1",
];

/// Numbered families of built-in style names, lower-cased.
static BUILT_IN_STYLE_FAMILIES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:heading|toc|index) [1-9]|(?:list|list bullet|list number|list continue) [2-5]|outline list [1-3]|(?:grid|list) table [1-7](?: light)?(?: accent [1-6])?|plain table [1-5]|(?:light|medium|dark|colorful) (?:shading|list|grid)(?: [1-3])?(?: accent [1-6])?|table (?:simple|classic|colorful|columns|3d effects|contemporary|elegant|professional|subtle|web|theme|list|grid)(?: [1-8])?)$",
    )
    .ok()
});

/// Common font families: the fonts that come with Windows, macOS and
/// Microsoft Office, the fonts of the Office themes (including the names
/// they use for East Asian scripts) and the default fonts of LibreOffice.
/// Compared without case.
const KNOWN_FONTS: &[&str] = &[
    "Agency FB",
    "Aharoni",
    "Algerian",
    "American Typewriter",
    "Andale Mono",
    "Angsana New",
    "AngsanaUPC",
    "Aparajita",
    "Apple Color Emoji",
    "Aptos",
    "Aptos Display",
    "Aptos Mono",
    "Aptos Narrow",
    "Aptos Serif",
    "Arabic Typesetting",
    "Arial",
    "Arial Black",
    "Arial Narrow",
    "Arial Rounded MT Bold",
    "Arial Unicode MS",
    "Avenir",
    "Avenir Next",
    "Bahnschrift",
    "Baskerville",
    "Baskerville Old Face",
    "Batang",
    "BatangChe",
    "Bodoni MT",
    "Book Antiqua",
    "Bookman Old Style",
    "Bradley Hand ITC",
    "Browallia New",
    "Brush Script MT",
    "Calibri",
    "Calibri Light",
    "Californian FB",
    "Cambria",
    "Cambria Math",
    "Candara",
    "Castellar",
    "Century",
    "Century Gothic",
    "Century Schoolbook",
    "Comic Sans MS",
    "Consolas",
    "Constantia",
    "Cooper Black",
    "Copperplate Gothic Bold",
    "Cordia New",
    "CordiaUPC",
    "Corbel",
    "Courier",
    "Courier New",
    "DaunPenh",
    "David",
    "DejaVu Sans",
    "DejaVu Sans Mono",
    "DejaVu Serif",
    "DengXian",
    "DengXian Light",
    "Didot",
    "DokChampa",
    "Dotum",
    "Ebrima",
    "Edwardian Script ITC",
    "Estrangelo Edessa",
    "Euphemia",
    "Franklin Gothic Book",
    "Franklin Gothic Demi",
    "Franklin Gothic Medium",
    "FrankRuehl",
    "Futura",
    "Gabriola",
    "Gadugi",
    "Garamond",
    "Gautami",
    "Geneva",
    "Georgia",
    "Gill Sans",
    "Gill Sans MT",
    "Gisha",
    "Gulim",
    "GulimChe",
    "Gungsuh",
    "Helvetica",
    "Helvetica Neue",
    "Hoefler Text",
    "Impact",
    "Iskoola Pota",
    "Javanese Text",
    "Kalinga",
    "Kartika",
    "Khmer UI",
    "Kokila",
    "Lao UI",
    "Latha",
    "Leelawadee",
    "Leelawadee UI",
    "Levenim MT",
    "Liberation Mono",
    "Liberation Sans",
    "Liberation Serif",
    "Lucida Bright",
    "Lucida Console",
    "Lucida Grande",
    "Lucida Handwriting",
    "Lucida Sans",
    "Lucida Sans Typewriter",
    "Lucida Sans Unicode",
    "Malgun Gothic",
    "Mangal",
    "Marlett",
    "Meiryo",
    "Meiryo UI",
    "Menlo",
    "Microsoft Himalaya",
    "Microsoft JhengHei",
    "Microsoft JhengHei UI",
    "Microsoft New Tai Lue",
    "Microsoft PhagsPa",
    "Microsoft Sans Serif",
    "Microsoft Tai Le",
    "Microsoft Uighur",
    "Microsoft YaHei",
    "Microsoft YaHei UI",
    "Microsoft Yi Baiti",
    "MingLiU",
    "MingLiU-ExtB",
    "Miriam",
    "Monaco",
    "Mongolian Baiti",
    "MoolBoran",
    "MS Gothic",
    "MS Mincho",
    "MS PGothic",
    "MS PMincho",
    "MS Reference Sans Serif",
    "MS UI Gothic",
    "MV Boli",
    "Myanmar Text",
    "Narkisim",
    "Nirmala UI",
    "Noto Sans",
    "Noto Serif",
    "NSimSun",
    "Nyala",
    "OpenSymbol",
    "Optima",
    "Palatino",
    "Palatino Linotype",
    "Perpetua",
    "Phagspa",
    "Plantagenet Cherokee",
    "PMingLiU",
    "Raavi",
    "Rockwell",
    "Rod",
    "Segoe Print",
    "Segoe Script",
    "Segoe UI",
    "Segoe UI Black",
    "Segoe UI Emoji",
    "Segoe UI Historic",
    "Segoe UI Light",
    "Segoe UI Semibold",
    "Segoe UI Semilight",
    "Segoe UI Symbol",
    "Shruti",
    "SimHei",
    "Simplified Arabic",
    "SimSun",
    "SimSun-ExtB",
    "Sitka Banner",
    "Sitka Display",
    "Sitka Heading",
    "Sitka Small",
    "Sitka Subheading",
    "Sitka Text",
    "Sylfaen",
    "Symbol",
    "Tahoma",
    "Times",
    "Times New Roman",
    "Traditional Arabic",
    "Trebuchet MS",
    "Tunga",
    "Tw Cen MT",
    "Urdu Typesetting",
    "Utsaah",
    "Vani",
    "Verdana",
    "Vijaya",
    "Vrinda",
    "Webdings",
    "Wingdings",
    "Wingdings 2",
    "Wingdings 3",
    "Yu Gothic",
    "Yu Gothic Light",
    "Yu Gothic UI",
    "Yu Mincho",
    "宋体",
    "黑体",
    "等线",
    "等线 Light",
    "新細明體",
    "細明體",
    "微軟正黑體",
    "微软雅黑",
    "맑은 고딕",
    "바탕",
    "굴림",
    "游ゴシック",
    "游ゴシック Light",
    "游明朝",
    "ＭＳ ゴシック",
    "ＭＳ 明朝",
    "ＭＳ Ｐゴシック",
    "ＭＳ Ｐ明朝",
    "メイリオ",
];

/// Names of the Office themes and their schemes.
const THEME_NAMES: &[&str] = &[
    "Office Theme",
    "Office",
    "Office 2007 - 2010",
    "Office 2013 - 2022",
    "Tema de Office",
    "Tema do Office",
    "Tema di Office",
    "Thème Office",
    "Office-Design",
];

/// Characters kept in a date picture (`\@ "dd/MM/yyyy"`).
const DATE_PICTURE: &str = "dMyHhmsAaPp/.:,- ";
/// Characters kept in a number picture (`\# "#,##0.00"`).
const NUMBER_PICTURE: &str = "0#x.,;+-% ";
/// Field names and format keywords that carry no document text.
const FIELD_WORDS: &[&str] = &[
    "PAGE",
    "NUMPAGES",
    "SECTIONPAGES",
    "SECTION",
    "TOC",
    "PAGEREF",
    "NOTEREF",
    "REF",
    "DATE",
    "TIME",
    "SAVEDATE",
    "PRINTDATE",
    "CREATEDATE",
    "EDITTIME",
    "NUMWORDS",
    "NUMCHARS",
    "MERGEFORMAT",
    "CHARFORMAT",
    "ARABIC",
    "Arabic",
    "arabic",
    "ALPHABETIC",
    "Alphabetic",
    "alphabetic",
    "ROMAN",
    "Roman",
    "roman",
    "Upper",
    "Lower",
    "Caps",
    "FirstCap",
    "Ordinal",
    "CardText",
    "OrdText",
];

/// Names given to things in the layout parts, replaced consistently in
/// every part of one document.
#[derive(Debug, Default)]
pub(super) struct Names {
    /// Font name → its `w:family` in the font table.
    families: HashMap<String, String>,
    styles: HashMap<String, String>,
    style_names: HashMap<String, String>,
    /// (font, its family) → the font kept.
    fonts: HashMap<(String, Option<String>), String>,
    /// Ids and names of things in an .odt (lists, tables, sections…).
    ids: HashMap<String, String>,
    /// Distinct style names and fonts replaced.
    pub(super) replaced: usize,
}

impl Names {
    pub(super) fn new(families: HashMap<String, String>) -> Self {
        Self {
            families,
            ..Self::default()
        }
    }

    /// Replaces the font families: in an .odt each part declares its own.
    pub(super) fn set_families(&mut self, families: HashMap<String, String>) {
        self.families = families;
    }

    /// The generated id for a style id.
    pub(super) fn style_id(&mut self, id: &str) -> String {
        let next = self.styles.len() + 1;
        self.styles
            .entry(id.to_owned())
            .or_insert_with(|| format!("NemoStyle{next}"))
            .clone()
    }

    /// A built-in style name, or a neutral one.
    pub(super) fn style_name(&mut self, name: &str) -> String {
        if built_in_style(name) {
            return name.to_owned();
        }
        if let Some(neutral) = self.style_names.get(name) {
            return neutral.clone();
        }
        self.replaced += 1;
        let neutral = format!("Style {}", self.style_names.len() + 1);
        self.style_names.insert(name.to_owned(), neutral.clone());
        neutral
    }

    /// An .odt style name: a LibreOffice built-in name, or a generated one.
    pub(super) fn odf_style(&mut self, name: &str) -> String {
        if odf_built_in_style(name) {
            return name.to_owned();
        }
        self.style_id(name)
    }

    /// A generated name for an id or a name given to a thing of an .odt
    /// (a list, table, section, index or note), the same for the same value.
    pub(super) fn odf_id(&mut self, id: &str) -> String {
        let next = self.ids.len() + 1;
        self.ids
            .entry(id.to_owned())
            .or_insert_with(|| format!("nemo{next}"))
            .clone()
    }

    /// A known font, or the generic font of its family.
    pub(super) fn font(&mut self, name: &str) -> String {
        if name.is_empty() || theme_font_reference(name) {
            return name.to_owned();
        }
        let key = (name.to_owned(), self.families.get(name).cloned());
        if let Some(font) = self.fonts.get(&key) {
            return font.clone();
        }
        let font = if known_font(name) {
            name.to_owned()
        } else {
            self.replaced += 1;
            generic_font(key.1.as_deref()).to_owned()
        };
        self.fonts.insert(key, font.clone());
        font
    }
}

fn built_in_style(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    let lower = lower.strip_suffix(" char").unwrap_or(&lower);
    BUILT_IN_STYLES.contains(&lower)
        || BUILT_IN_STYLE_FAMILIES
            .as_ref()
            .is_some_and(|re| re.is_match(lower))
}

pub(super) fn known_font(name: &str) -> bool {
    KNOWN_FONTS
        .iter()
        .any(|font| font.eq_ignore_ascii_case(name))
}

/// `+mj-lt`, `+mn-ea`…: the major or minor font of the theme.
fn theme_font_reference(name: &str) -> bool {
    matches!(
        name,
        "+mj-lt" | "+mj-ea" | "+mj-cs" | "+mn-lt" | "+mn-ea" | "+mn-cs"
    )
}

fn generic_font(family: Option<&str>) -> &'static str {
    match family {
        Some("roman") => "Times New Roman",
        Some("swiss") => "Arial",
        Some("modern") => "Courier New",
        _ => "Calibri",
    }
}

/// An Office theme name, or `neutral`. The flag tells whether it changed.
pub(super) fn theme_name(name: &str, neutral: &str) -> (String, bool) {
    if THEME_NAMES.contains(&name) {
        (name.to_owned(), false)
    } else {
        (neutral.to_owned(), name != neutral)
    }
}

/// A four-letter script code (`Jpan`, `Hans`…).
pub(super) fn script_code(value: &str) -> bool {
    let mut chars = value.chars();
    value.len() == 4
        && chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_lowercase())
}

/// The text of a list number without letters or digits: only its
/// placeholders (`%1`…`%9`) and symbols stay. A single character is a
/// bullet and stays as it is.
pub(super) fn level_text(value: &str) -> String {
    if value.chars().count() <= 1 {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            out.push(c);
            if let Some(&d) = chars.peek()
                && ('1'..='9').contains(&d)
            {
                out.push(d);
                chars.next();
            }
        } else if c.is_whitespace() {
            if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                out.push(c);
            }
        } else if !c.is_alphanumeric() {
            out.push(c);
        }
    }
    out
}

/// A value with no free text: a number (with a unit), a list of numbers, an
/// even-length hexadecimal number, a GUID, a VML shape id, a keyword
/// (`lowerLetter`, `accent1`), a language tag or a few symbols.
pub(super) fn structural(value: &str) -> bool {
    static SHAPE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r"^(?:[+-]?[0-9]+(?:\.[0-9]+)?(?:%|pt|px|in|cm|mm|pc|pi|em|ex)?|[+-]?[0-9]+(?:\.[0-9]+)?(?:,[+-]?[0-9]+(?:\.[0-9]+)?)+|[a-z][A-Za-z]{0,39}[0-9]{0,2}|#?_x0000_[a-z][0-9]+|\{[0-9A-Fa-f-]{36}\}|[a-z]{1,3}-[A-Za-z0-9]{2,8}(?:-[A-Za-z0-9]{2,8})?|[^\p{L}\p{N}\s]{1,3})$",
        )
        .ok()
    });
    value.is_empty() || hex(value) || SHAPE.as_ref().is_some_and(|re| re.is_match(value))
}

fn hex(value: &str) -> bool {
    value.len().is_multiple_of(2)
        && value.len() <= 32
        && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A VML `style`: declarations whose values are numbers or keywords.
pub(super) fn css(value: &str) -> bool {
    value
        .split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .all(|declaration| {
            declaration.split_once(':').is_some_and(|(property, v)| {
                let v = v.trim();
                !property.is_empty()
                    && property
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b == b'-')
                    && (structural(v) || v.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'))
            })
        })
}

/// The text of a drawing position element: a keyword for `align`, an
/// integer for the others.
pub(super) fn drawing_value(element: &str, value: &str) -> bool {
    let value = value.trim();
    match element {
        "align" => [
            "left", "right", "center", "inside", "outside", "top", "bottom",
        ]
        .contains(&value),
        _ => {
            let digits = value.strip_prefix('-').unwrap_or(value);
            !digits.is_empty() && digits.len() <= 20 && digits.bytes().all(|b| b.is_ascii_digit())
        }
    }
}

/// The text a drawing position element gets when its own was removed, so
/// the element keeps the value it requires.
pub(super) fn drawing_default(element: &str) -> &'static str {
    match element {
        // Valid both horizontally and vertically.
        "align" => "center",
        _ => "0",
    }
}

/// A language as Word writes it: a tag such as `es-ES`, `zh-Hant-TW` or
/// `x-none`, or a four-digit hexadecimal language id.
pub(super) fn language_tag(value: &str) -> bool {
    static TAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r"^(?:(?:[a-z]{2,3}|x)(?:-[A-Z][a-z]{3})?(?:-(?:[A-Z]{2}|[0-9]{3}|none))?|[0-9A-Fa-f]{4})$",
        )
        .ok()
    });
    value.is_empty() || TAG.as_ref().is_some_and(|re| re.is_match(value))
}

/// Bookmarks that Word generates (table of contents, cross references, the
/// last edit position). Bookmarks named by a person are removed.
pub(super) fn generated_bookmark(name: &str) -> bool {
    if name == "_GoBack" {
        return true;
    }
    ["_Toc", "_Ref", "_Hlk"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// A field instruction without document text, and whether it changed.
/// Keywords, switches and generated bookmarks stay; date and number
/// pictures keep only their format characters; heading ranges (`"1-3"`)
/// stay; bare numbers are removed. `None` when the instruction holds
/// anything else (`HYPERLINK "mailto:…"`, `MERGEFIELD`, a user bookmark),
/// and then it is removed whole.
pub(super) fn sanitize_field(instruction: &str) -> Option<(String, bool)> {
    let mut words: Vec<String> = Vec::new();
    let mut changed = false;
    let mut switch: Option<char> = None;
    let mut rest = instruction;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some(quoted) = rest.strip_prefix('"') {
            let end = quoted.find('"')?;
            let inner = &quoted[..end];
            rest = &quoted[end + 1..];
            let kept: String = match switch {
                Some('@') => inner
                    .chars()
                    .filter(|c| DATE_PICTURE.contains(*c))
                    .collect(),
                Some('#') => inner
                    .chars()
                    .filter(|c| NUMBER_PICTURE.contains(*c))
                    .collect(),
                _ if heading_range(inner) => inner.to_owned(),
                _ => return None,
            };
            changed |= kept != inner;
            words.push(format!("\"{kept}\""));
            switch = None;
            continue;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let word = &rest[..end];
        rest = &rest[end..];
        let mut chars = word.chars();
        if let (Some('\\'), Some(s), None) = (chars.next(), chars.next(), chars.next())
            && (s.is_ascii_alphabetic() || "*#@!".contains(s))
        {
            words.push(word.to_owned());
            switch = Some(s);
        } else if FIELD_WORDS.contains(&word) || generated_bookmark(word) {
            words.push(word.to_owned());
            switch = None;
        } else if word.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            changed = true;
        } else {
            return None;
        }
    }
    if !changed {
        return Some((instruction.to_owned(), false));
    }
    let joined = words.join(" ");
    Some((
        if joined.is_empty() {
            String::new()
        } else {
            format!(" {joined} ")
        },
        true,
    ))
}

/// `"1-3"`: the heading levels of a table of contents.
fn heading_range(value: &str) -> bool {
    let level = |s: &str| s.len() == 1 && s.bytes().all(|b| (b'1'..=b'9').contains(&b));
    match value.split_once('-') {
        Some((from, to)) => level(from) && level(to),
        None => level(value),
    }
}

/// Font name → `w:family`, from the font table. A table that cannot be read
/// gives what was read so far: unknown fonts then get the default generic
/// font.
pub(super) fn font_families(xml: &[u8]) -> HashMap<String, String> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut families = HashMap::new();
    let mut current: Option<String> = None;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.local_name().as_ref() {
                "font" => current = local_attr(&e, "name"),
                "family" => {
                    if let (Some(font), Some(family)) = (&current, local_attr(&e, "val")) {
                        families.insert(font.clone(), family);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => return families,
            _ => {}
        }
        buf.clear();
    }
}

/// An attribute's value by its local name, whatever its prefix.
fn local_attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes().filter_map(Result::ok).find_map(|a| {
        (AsRef::<str>::as_ref(&a.key.local_name()) == name)
            .then(|| {
                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .ok()
                    .map(|v| v.into_owned())
            })
            .flatten()
    })
}

/// LibreOffice's built-in style names, decoded (`_20_` is a space) and
/// lower-cased. They are internal names, the same in every language.
/// Numbered families are matched by [`ODF_BUILT_IN_STYLE_FAMILIES`].
const ODF_BUILT_IN_STYLES: &[&str] = &[
    "standard",
    "default style",
    "default page style",
    "default paragraph style",
    "heading",
    "text body",
    "body text",
    "title",
    "subtitle",
    "header",
    "footer",
    "header and footer",
    "header left",
    "header right",
    "footer left",
    "footer right",
    "footnote",
    "endnote",
    "caption",
    "index",
    "list",
    "table contents",
    "table heading",
    "quotations",
    "preformatted text",
    "signature",
    "salutation",
    "sender",
    "addressee",
    "marginalia",
    "horizontal line",
    "list contents",
    "list heading",
    "text body indent",
    "first line indent",
    "hanging indent",
    "frame contents",
    "illustration",
    "drawing",
    "figure",
    "table",
    "text",
    "contents heading",
    "index heading",
    "user index heading",
    "illustration index heading",
    "object index heading",
    "table index heading",
    "figure index heading",
    "bibliography heading",
    "footnote symbol",
    "endnote symbol",
    "footnote anchor",
    "endnote anchor",
    "footnote characters",
    "endnote characters",
    "internet link",
    "visited internet link",
    "emphasis",
    "strong emphasis",
    "source text",
    "numbering symbols",
    "bullet symbols",
    "placeholder",
    "page number",
    "line numbering",
    "main index entry",
    "index link",
    "graphics",
    "frame",
    "ole",
    "formula",
    "labels",
    "watermark",
    "first page",
    "left page",
    "right page",
    "envelope",
    "html",
    "landscape",
    "outline",
    "numbering 123",
    "numbering abc",
    "numbering abc upper",
    "numbering ivx",
    "numbering ivx upper",
    "bullet •",
    "bullet –",
    "bullet ☑",
    "bullet ❑",
    "bullet →",
    "objectwithoutfill",
    "objectwitharrow",
    "objectwithshadow",
];

/// Numbered families of LibreOffice built-in style names, decoded and
/// lower-cased.
static ODF_BUILT_IN_STYLE_FAMILIES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"^(?:heading|contents|index|user index|list|numbering|list bullet|list number|list contents|list heading) [0-9]{1,2}(?: (?:start|end|cont\.))?$",
    )
    .ok()
});

/// True for a LibreOffice built-in style name, encoded (`Heading_20_1`) or
/// not (`Heading 1`).
pub(super) fn odf_built_in_style(name: &str) -> bool {
    let decoded = name.replace("_20_", " ").to_lowercase();
    ODF_BUILT_IN_STYLES.contains(&decoded.as_str())
        || ODF_BUILT_IN_STYLE_FAMILIES
            .as_ref()
            .is_some_and(|re| re.is_match(&decoded))
}

/// An .odt attribute value with no free text, as one token: a number (with
/// a unit), a lower-case keyword with hyphens (`from-top`), a colour
/// (`#1a2b3c`) or a few symbols. No run of 7 or more digits (a phone or an
/// id number) passes.
pub(super) fn odf_value(value: &str) -> bool {
    static NUMBER: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:%|pt|px|in|cm|mm|pc|pi|em|ex|deg|rad|grad)?$")
            .ok()
    });
    if long_digits(value) {
        return false;
    }
    value.is_empty()
        || keyword(value)
        || color(value)
        || symbols(value)
        || NUMBER.as_ref().is_some_and(|re| re.is_match(value))
}

/// Words of the attributes that hold a list of tokens: border styles and
/// text positions.
const LIST_WORDS: &[&str] = &[
    "none",
    "hidden",
    "solid",
    "dotted",
    "dashed",
    "double",
    "groove",
    "ridge",
    "inset",
    "outset",
    "fine-dashed",
    "dash-dot",
    "dash-dot-dot",
    "double-thin",
    "thin",
    "medium",
    "thick",
    "transparent",
    "super",
    "sub",
];

/// A list of at most `max` tokens separated by spaces (`0.5pt solid
/// #000000`, `super 58%`): lengths and percentages (a bare number only when
/// it is 0), colours and the words of borders and text positions.
pub(super) fn odf_list(value: &str, max: usize) -> bool {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    tokens.len() <= max && tokens.iter().all(|t| list_token(t))
}

fn list_token(token: &str) -> bool {
    let measure = token.bytes().any(|b| b.is_ascii_digit())
        && (token.ends_with(|c: char| c.is_ascii_alphabetic() || c == '%')
            || token
                .trim_start_matches(['+', '-'])
                .bytes()
                .all(|b| b == b'0' || b == b'.'));
    odf_value(token) && (color(token) || LIST_WORDS.contains(&token) || measure)
}

/// The type of a custom shape: a keyword, or a shape imported from Office
/// (`ooxml-flowChartProcess`, `mso-spt100`).
pub(super) fn shape_type(value: &str) -> bool {
    static IMPORTED: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^(?:ooxml-[A-Za-z]{1,40}[0-9]{0,2}|mso-spt[0-9]{1,3})$").ok()
    });
    odf_value(value) || IMPORTED.as_ref().is_some_and(|re| re.is_match(value))
}

/// The number LibreOffice gives a note on its own: digits, a roman numeral
/// or a letter.
pub(super) fn auto_note_number(value: &str) -> bool {
    static ROMAN: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^(?:m{0,3}(?:cm|cd|d?c{0,3})(?:xc|xl|l?x{0,3})(?:ix|iv|v?i{0,3})|M{0,3}(?:CM|CD|D?C{0,3})(?:XC|XL|L?X{0,3})(?:IX|IV|V?I{0,3}))$").ok()
    });
    let digits = (1..=4).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit());
    let letter = value.len() == 1 && value.bytes().all(|b| b.is_ascii_alphabetic());
    let roman = !value.is_empty() && ROMAN.as_ref().is_some_and(|re| re.is_match(value));
    digits || letter || roman
}

/// Whether `value` holds 7 or more digits in a row.
fn long_digits(value: &str) -> bool {
    let mut run = 0;
    for b in value.bytes() {
        run = if b.is_ascii_digit() { run + 1 } else { 0 };
        if run >= 7 {
            return true;
        }
    }
    false
}

/// One to three symbols (`.`, `-`).
fn symbols(value: &str) -> bool {
    (1..=3).contains(&value.chars().count())
        && value
            .chars()
            .all(|c| !c.is_alphanumeric() && !c.is_whitespace() && !c.is_control())
}

/// `#rrggbb`.
fn color(value: &str) -> bool {
    value
        .strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A lower-case keyword with hyphens: `paragraph-content`.
fn keyword(value: &str) -> bool {
    value.len() <= 40
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        && value.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
}

/// Words that drawing geometry (paths, transformations, shape formulas)
/// is written with, and length units.
const GEOMETRY_WORDS: &[&str] = &[
    "in",
    "cm",
    "mm",
    "pt",
    "pc",
    "px",
    "rotate",
    "translate",
    "scale",
    "skewx",
    "skewy",
    "matrix",
    "rect",
    "auto",
    "sin",
    "cos",
    "tan",
    "atan",
    "atan2",
    "sqrt",
    "abs",
    "min",
    "max",
    "if",
    "pi",
    "left",
    "top",
    "right",
    "bottom",
    "width",
    "height",
    "xstretch",
    "ystretch",
    "hasstroke",
    "hasfill",
    "logwidth",
    "logheight",
    "logleft",
    "logtop",
    "logright",
    "logbottom",
];

/// Drawing geometry: numbers, separators, single-letter commands (`M`, `L`,
/// `Z`), formula references (`?f0`, `$1`) and the words of
/// [`GEOMETRY_WORDS`].
pub(super) fn geometry(value: &str) -> bool {
    if long_digits(value) {
        return false;
    }
    let mut word = String::new();
    for c in value.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_alphabetic() {
            word.push(c);
            continue;
        }
        if word.chars().count() > 1 && !GEOMETRY_WORDS.contains(&word.to_lowercase().as_str()) {
            return false;
        }
        word.clear();
        if !(c.is_ascii_digit() || c.is_whitespace() || ".,+-*/()?$#%".contains(c)) {
            return false;
        }
    }
    true
}

/// A list number format: `1`, `a`, `A`, `i`, `I`, none, or a format of
/// other scripts without Latin letters (`一, 二, 三`).
pub(super) fn num_format(value: &str) -> bool {
    matches!(value, "" | "1" | "a" | "A" | "i" | "I")
        || (value.chars().count() <= 16
            && !value.chars().any(|c| c.is_ascii_alphanumeric())
            && value.chars().any(char::is_alphanumeric))
}

/// Bookmarks that LibreOffice or Word generate (headings of a table of
/// contents, numbered paragraphs, cross references).
pub(super) fn odf_generated_bookmark(name: &str) -> bool {
    static GENERATED: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^__Ref(?:Heading|NumPara)__(?:_Toc)?[0-9]+(?:_[0-9]+)?$").ok()
    });
    generated_bookmark(name) || GENERATED.as_ref().is_some_and(|re| re.is_match(name))
}

/// An ISO 639 language code (`es`, `cat`) or a LibreOffice special one.
pub(super) fn language_code(value: &str) -> bool {
    (2..=3).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_lowercase())
}

/// An ISO 3166 country code (`ES`) or a UN M.49 region (`419`).
pub(super) fn country_code(value: &str) -> bool {
    (value.len() == 2 && value.bytes().all(|b| b.is_ascii_uppercase()))
        || (value.len() == 3 && value.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether the namespace prefix of an element or attribute name, or the one
/// a declaration (`xmlns:…`) binds, is one of `known`, `xml`, or `ns` and a
/// number as some XML libraries write them. A prefix is a name the author
/// chose, so any other one could be any text.
pub(super) fn prefix_kept(qname: &str, known: &[&str]) -> bool {
    let prefix = match qname.strip_prefix("xmlns:") {
        Some(declared) => declared,
        None => match qname.split_once(':') {
            Some((prefix, _)) => prefix,
            None => return true,
        },
    };
    prefix == "xml"
        || known.contains(&prefix)
        || prefix
            .strip_prefix("ns")
            .is_some_and(|n| (1..=3).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_are_kept_only_from_the_allow_list() {
        let known = &["w", "w14"];
        for kept in [
            "w:p",
            "w14:x",
            "xmlns:w",
            "xmlns",
            "p",
            "xml:lang",
            "ns0:p",
            "xmlns:ns12",
        ] {
            assert!(prefix_kept(kept, known), "{kept}");
        }
        for gone in [
            "laura12345678Z:p",
            "xmlns:laura",
            "ns1234:p",
            "ns:p",
            "nsx:p",
        ] {
            assert!(!prefix_kept(gone, known), "{gone}");
        }
    }

    #[test]
    fn level_texts_keep_placeholders_and_symbols() {
        assert_eq!(level_text("Laura Inventada 12345678Z - %1."), "- %1.");
        assert_eq!(level_text("%1.%2.%3)"), "%1.%2.%3)");
        assert_eq!(level_text("Artículo %1:"), "%1:");
        assert_eq!(level_text("o"), "o");
        assert_eq!(level_text("\u{F0B7}"), "\u{F0B7}");
        assert_eq!(level_text("(%1)"), "(%1)");
    }

    #[test]
    fn built_in_style_names_are_recognized() {
        for name in [
            "Normal",
            "heading 1",
            "Heading 9",
            "Title",
            "toc 3",
            "List Paragraph",
            "Table Grid",
            "Grid Table 4 Accent 1",
            "Heading 1 Char",
            "List Bullet 2",
        ] {
            assert!(built_in_style(name), "{name}");
        }
        for name in ["Cliente", "Título 1 Car", "heading 10", "Estilo de Laura"] {
            assert!(!built_in_style(name), "{name}");
        }
    }

    #[test]
    fn names_are_replaced_consistently() {
        let families = HashMap::from([("Letra Inventada".to_owned(), "modern".to_owned())]);
        let mut names = Names::new(families);
        assert_eq!(names.style_id("Cliente"), "NemoStyle1");
        assert_eq!(names.style_id("Heading1"), "NemoStyle2");
        assert_eq!(names.style_id("Cliente"), "NemoStyle1");
        assert_eq!(names.style_name("heading 1"), "heading 1");
        assert_eq!(names.style_name("Cliente"), "Style 1");
        assert_eq!(names.style_name("Cliente"), "Style 1");
        assert_eq!(names.font("calibri"), "calibri");
        assert_eq!(names.font("Letra Inventada"), "Courier New");
        assert_eq!(names.font("Otra Letra"), "Calibri");
        assert_eq!(names.font("+mj-lt"), "+mj-lt");
        assert_eq!(names.font("+Laura"), "Calibri");
        assert_eq!(names.replaced, 4);
    }

    #[test]
    fn only_values_without_free_text_are_structural() {
        for value in [
            "",
            "1440",
            "-5",
            "12.5pt",
            "50%",
            "00A1B2C3",
            "020F0502020204030204",
            "21600,21600",
            "lowerLetter",
            "accent1",
            "auto",
            "es-ES",
            "x-none",
            "_x0000_t75",
            "#_x0000_t75",
            "{28A0092B-C50C-407E-A947-70E740481C1C}",
            ",",
            "--",
        ] {
            assert!(structural(value), "{value:?}");
        }
        for value in [
            "12345678Z",
            "12345678z",
            "laura.inventada@example.com",
            "Laura Inventada",
            "Cliente",
            "B12345674",
            "windows 1252",
            "001, 002, 003, ...",
        ] {
            assert!(!structural(value), "{value:?}");
        }
        assert!(css("width:9pt;height:9pt;position:absolute"));
        assert!(!css("width:9pt;font-family:Laura Inventada"));
    }

    #[test]
    fn field_instructions_keep_only_format_characters() {
        for (instruction, expected) in [
            (" PAGE ", " PAGE "),
            ("PAGE \\* MERGEFORMAT", "PAGE \\* MERGEFORMAT"),
            (
                " TOC \\o \"1-3\" \\h \\z \\u ",
                " TOC \\o \"1-3\" \\h \\z \\u ",
            ),
            (" PAGEREF _Toc123456 \\h ", " PAGEREF _Toc123456 \\h "),
            (" DATE \\@ \"dd/MM/yyyy\" ", " DATE \\@ \"dd/MM/yyyy\" "),
            (" DATE \\@ \"612 345 678\" ", " DATE \\@ \"  \" "),
            (" DATE \\@ \"12345678M\" ", " DATE \\@ \"M\" "),
            (" DATE \\@ \"d 'de' MMMM\" ", " DATE \\@ \"d d MMMM\" "),
            (" PAGE 87654321 ", " PAGE "),
            (" =SUM \\# \"#,##0.00\" ", ""),
            ("", ""),
        ] {
            match sanitize_field(instruction) {
                Some((text, _)) => assert_eq!(text, expected, "{instruction:?}"),
                None => assert_eq!(expected, "", "{instruction:?} was removed"),
            }
        }
        for unsafe_ in [
            " HYPERLINK \"mailto:ana@example.com\" ",
            " MERGEFIELD Nombre ",
            " INCLUDETEXT \"C:\\\\Users\\\\x\" ",
            " REF Ana_Ruiz ",
            " TOC \\o \"612 345 678\" ",
            " DATE \\@ \"dd",
        ] {
            assert!(sanitize_field(unsafe_).is_none(), "{unsafe_:?}");
        }
        assert_eq!(
            sanitize_field(" PAGE \\* Arabic "),
            Some((" PAGE \\* Arabic ".to_owned(), false))
        );
    }

    #[test]
    fn generated_bookmarks_are_recognized() {
        assert!(generated_bookmark("_GoBack"));
        assert!(generated_bookmark("_Toc123"));
        assert!(!generated_bookmark("_Toc"));
        assert!(!generated_bookmark("Cliente_Ana"));
    }

    #[test]
    fn drawing_values_are_numbers_or_keywords() {
        assert!(drawing_value("posOffset", "12700"));
        assert!(drawing_value("posOffset", "-5"));
        assert!(drawing_value("align", "center"));
        assert!(!drawing_value("align", "12345678Z"));
        assert!(!drawing_value("posOffset", "Laura"));
        assert!(!drawing_value("pctWidth", "1.5"));
    }

    #[test]
    fn odf_built_in_styles_are_recognized() {
        for name in [
            "Standard",
            "Heading_20_1",
            "Text_20_body",
            "Title",
            "Contents 10",
        ] {
            assert!(odf_built_in_style(name), "{name}");
        }
        for name in ["P1", "Laura", "Estilo_20_Quirtelo", "Heading_20_Ana"] {
            assert!(!odf_built_in_style(name), "{name}");
        }
    }

    #[test]
    fn odf_values_are_numbers_keywords_colours_or_lists_of_them() {
        for value in [
            "12pt", "-0.5cm", "58%", "#1a2b3c", "from-top", "true", ".", "",
        ] {
            assert!(odf_value(value), "{value}");
        }
        for value in [
            "Laura Ferzogui",
            "laura ferzogui",
            "Quirtelo",
            "lauraFerzogui",
            "file:///x",
            "612345678",
            "+34612345678",
            "0012ab34",
            "a,b",
        ] {
            assert!(!odf_value(value), "{value}");
        }
        for value in [
            "0.5pt solid #000000",
            "0.002cm 0.035cm 0",
            "super 58%",
            "none",
        ] {
            assert!(odf_list(value, 3), "{value}");
        }
        for value in [
            "laura ferzogui",
            "612 345 678",
            "+34 612 345 678",
            "1pt 6123456pt",
            "1pt 1pt 1pt 1pt",
        ] {
            assert!(!odf_list(value, 3), "{value}");
        }
        assert!(shape_type("ooxml-flowChartProcess") && shape_type("mso-spt100"));
        assert!(!shape_type("612345678") && !shape_type("Quirtelo"));
        for value in ["1", "12", "ii", "IV", "a", "B"] {
            assert!(auto_note_number(value), "{value}");
        }
        for value in ["12Z4", "Q1", "ab", "Laura", "12345", ""] {
            assert!(!auto_note_number(value), "{value}");
        }
    }

    #[test]
    fn geometry_keeps_commands_numbers_and_formula_words() {
        for value in [
            "M 0 0 L 100 100 Z",
            "M0,0L100,100z",
            "rotate (0.5) translate (1in 2in)",
            "logwidth*?f0/21600",
            "0 0 21600 21600",
        ] {
            assert!(geometry(value), "{value}");
        }
        for value in ["Laura", "M 0 0 Quirtelo", "x@y", "M 0 612345678"] {
            assert!(!geometry(value), "{value}");
        }
    }

    #[test]
    fn odf_codes_formats_and_bookmarks() {
        assert!(num_format("A") && num_format("") && num_format("一, 二, 三"));
        assert!(!num_format("Ana") && !num_format("12"));
        assert!(odf_generated_bookmark("__RefHeading___Toc12_34"));
        assert!(odf_generated_bookmark("_Toc123"));
        assert!(!odf_generated_bookmark("Laura_Ferzogui"));
        assert!(language_code("es") && !language_code("Laura"));
        assert!(country_code("ES") && country_code("419") && !country_code("Ferzogui"));
    }
}
