//! A small markdown renderer for Cairo: headings, paragraphs, lists, quotes, code blocks, inline `code`, **bold**
//! and [links](url) - what agents write in messages. Laid out to a width (words wrap; a word too long for a line is
//! split, never run past the edge), then drawn.

use cairo::{Context as Cr, FontSlant, FontWeight};

type Rgb = (f64, f64, f64);

#[derive(Clone, Copy)]
pub struct Style {
    pub body: &'static str,
    pub mono: &'static str,
    pub head: &'static str,
    /// headings in capitals (LCARS)
    pub upper_heads: bool,
    pub size: f64,
    pub text: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
    pub link: Rgb,
    pub code_bg: Rgb,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Plain,
    Bold,
    Italic,
    Strike,
    Code,
    Link,
    Head(u8),
    Quote,
    /// code, highlighted: 0 plain, 1 keyword, 2 string, 3 number, 4 comment, 5 type, 6 a call
    Hl(u8),
}

#[derive(Clone, Debug)]
struct Span {
    text: String,
    kind: Kind,
    /// where a link goes ([text](url), or an address written out)
    url: Option<String>,
}

/// One laid-out line
#[derive(Clone, Debug)]
pub struct Line {
    spans: Vec<Span>,
    /// its indent
    x: f64,
    /// its height
    pub h: f64,
    code: bool,
    quote: bool,
    /// task-list checkbox drawn in the hanging indent (`Some(true)` checked, `Some(false)` unchecked)
    check: Option<bool>,
    /// a table row: each cell's left, width, and wrapped lines
    cells: Vec<(f64, f64, Vec<Vec<Span>>)>,
    header: bool,
    /// the table's full width (for its rules)
    table_w: f64,
}

impl Line {
    fn text(spans: Vec<Span>, x: f64, h: f64) -> Line {
        Line { spans, x, h, code: false, quote: false, check: None, cells: vec![], header: false, table_w: 0.0 }
    }

    /// Its text as shown (for copying a selection)
    pub fn raw(&self) -> String {
        if !self.cells.is_empty() {
            return self
                .cells
                .iter()
                .map(|(_, _, ls)| ls.iter().map(|l| l.iter().map(|s| s.text.as_str()).collect::<String>()).collect::<Vec<_>>().join(" ").trim().to_string())
                .collect::<Vec<_>>()
                .join("\t");
        }
        self.spans.iter().map(|s| s.text.as_str()).collect::<String>().trim_end().to_string()
    }
}

/// A table's cells, from "| a | b |" (the outer bars optional).
fn table_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    t.split('|').map(|c| c.trim().to_string()).collect()
}

fn is_table_rule(line: &str) -> bool {
    let t = line.trim();
    t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// A markdown table laid out to `width`: columns as wide as their content, shrunk to fit (cells wrap).
fn layout_table(cr: &Cr, rows: &[Vec<String>], width: f64, st: &Style) -> Vec<Line> {
    let n = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if n == 0 {
        return vec![];
    }
    let pad = 14.0;
    // each column: its natural width (all on one line) and its least (its longest word)
    let mut natural = vec![0.0f64; n];
    let mut least = vec![0.0f64; n];
    for (ri, r) in rows.iter().enumerate() {
        for (c, cell) in r.iter().enumerate() {
            let kind = if ri == 0 { Kind::Bold } else { Kind::Plain };
            let spans = inline(cell, kind);
            let w: f64 = spans.iter().map(|s| width_of(cr, st, s.kind, &s.text)).sum();
            natural[c] = natural[c].max(w + pad);
            for s in &spans {
                for word in s.text.split_whitespace() {
                    least[c] = least[c].max(width_of(cr, st, s.kind, word) + pad + 2.0);
                }
            }
        }
    }
    for c in 0..n {
        natural[c] = natural[c].max(least[c]);
    }
    let total: f64 = natural.iter().sum();
    let widths: Vec<f64> = if total <= width {
        natural.clone()
    } else {
        // every column gets its longest word; the room left goes to each by how much more it would like
        let base: f64 = least.iter().sum();
        let room = (width - base).max(0.0);
        let want: f64 = natural.iter().zip(&least).map(|(n, l)| n - l).sum::<f64>().max(1.0);
        natural.iter().zip(&least).map(|(n, l)| l + (n - l) / want * room).collect()
    };
    let table_w: f64 = widths.iter().sum();
    let lh = st.size * 1.42;
    let mut out = vec![];
    for (ri, r) in rows.iter().enumerate() {
        let mut x = 0.0;
        let mut cells = vec![];
        let mut most = 1;
        for (c, w) in widths.iter().enumerate() {
            let text = r.get(c).cloned().unwrap_or_default();
            let kind = if ri == 0 { Kind::Bold } else { Kind::Plain };
            let lines = if text.is_empty() { vec![] } else { wrap_spans(cr, st, inline(&text, kind), w - pad) };
            most = most.max(lines.len());
            cells.push((x, *w, lines));
            x += w;
        }
        out.push(Line { spans: vec![], x: 0.0, h: most as f64 * lh + 8.0, code: false, quote: false, check: None, cells, header: ri == 0, table_w });
    }
    out
}

fn set_font(cr: &Cr, st: &Style, kind: Kind) -> f64 {
    let (face, slant, weight, size) = match kind {
        Kind::Plain | Kind::Link | Kind::Strike => (st.body, FontSlant::Normal, FontWeight::Normal, st.size),
        Kind::Bold => (st.body, FontSlant::Normal, FontWeight::Bold, st.size),
        Kind::Italic => (st.body, FontSlant::Italic, FontWeight::Normal, st.size),
        Kind::Code | Kind::Hl(_) => (st.mono, FontSlant::Normal, FontWeight::Normal, st.size * 0.92),
        Kind::Quote => (st.body, FontSlant::Italic, FontWeight::Normal, st.size),
        Kind::Head(n) => {
            let k = [1.55, 1.35, 1.18, 1.06][(n.clamp(1, 4) - 1) as usize];
            let w = if st.upper_heads { FontWeight::Normal } else { FontWeight::Bold };
            (st.head, FontSlant::Normal, w, st.size * k)
        }
    };
    select(cr, face, slant, weight);
    cr.set_font_size(size);
    size
}

/// select_font_face; on Windows the LCARS face comes through GDI (win.rs: the font beside the program)
pub fn select(cr: &Cr, face: &str, slant: FontSlant, weight: FontWeight) {
    #[cfg(windows)]
    if let Some(f) = crate::win::own_face(face, weight) {
        cr.set_font_face(&f);
        return;
    }
    cr.select_font_face(face, slant, weight);
}

/// The context's face, with a reference of our own. Not cr.font_face(): built without glib (as on Android) cairo-rs
/// takes none there and still gives one back, and the face was destroyed while in use.
fn current_face(cr: &Cr) -> cairo::FontFace {
    // SAFETY: the context's face is alive while the context is; the reference taken here is the one dropped
    unsafe { cairo::FontFace::from_raw_full(cairo::ffi::cairo_font_face_reference(cairo::ffi::cairo_get_font_face(cr.to_raw_none()))) }
}

/// The family, slant and weight of the context's face (a face that is not a toy one - Windows' LCARS - is asked
/// nothing: asking would put it in error)
fn described(own: &cairo::FontFace) -> (String, FontSlant, FontWeight) {
    if own.type_() != cairo::FontType::FontTypeToy {
        return ("(own)".into(), FontSlant::Normal, FontWeight::Normal);
    }
    (own.toy_get_family().unwrap_or_default(), own.toy_get_slant(), own.toy_get_weight())
}

fn width_of(cr: &Cr, st: &Style, kind: Kind, s: &str) -> f64 {
    set_font(cr, st, kind);
    width_fb(cr, s)
}

/// Faces tried, in order, for a character the span's own face lacks: Cairo's toy fonts do no fallback, so a ✅ in
/// an agent's message was a box (bug-20261206-104543-a636)
#[cfg(unix)]
const FALLBACK: [&str; 5] = ["Noto Color Emoji", "Noto Sans Symbols 2", "Noto Sans Symbols", "Symbola", "DejaVu Sans"];
#[cfg(windows)]
const FALLBACK: [&str; 3] = ["Segoe UI Emoji", "Segoe UI Symbol", "Arial"];

thread_local! {
    /// whether a face has a character, as asked once
    static HAS: std::cell::RefCell<std::collections::HashMap<(String, char), bool>> = Default::default();
}

/// Whether the context's current face draws `c` (not the missing-glyph box)
fn has(cr: &Cr, c: char) -> bool {
    let face = described(&current_face(cr)).0;
    let key = (face, c);
    if let Some(v) = HAS.with(|h| h.borrow().get(&key).copied()) {
        return v;
    }
    let v = cr.scaled_font().text_to_glyphs(0.0, 0.0, &c.to_string()).map(|(g, _)| g.first().is_some_and(|g| g.index() != 0)).unwrap_or(true);
    HAS.with(|h| h.borrow_mut().insert(key, v));
    v
}

/// The text in runs: each with the face to draw it in (None: the current one)
fn runs(cr: &Cr, s: &str) -> Vec<(Option<&'static str>, String)> {
    let mut out: Vec<(Option<&'static str>, String)> = Vec::new();
    if s.is_ascii() {
        return vec![(None, s.to_string())];
    }
    let own = current_face(cr);
    let (_, slant, weight) = described(&own);
    for c in s.chars() {
        let face = if c.is_ascii() || has(cr, c) {
            None
        } else {
            let found = FALLBACK.iter().copied().find(|f| {
                cr.select_font_face(f, slant, weight);
                has(cr, c)
            });
            cr.set_font_face(&own);
            found
        };
        match out.last_mut() {
            Some((f, t)) if *f == face => t.push(c),
            _ => out.push((face, c.to_string())),
        }
    }
    out
}

/// show_text with the fallback faces for the characters the current face lacks
pub fn show_fb(cr: &Cr, s: &str) {
    let own = current_face(cr);
    for (face, t) in runs(cr, s) {
        if let Some(f) = face {
            let (_, slant, weight) = described(&own);
            cr.select_font_face(f, slant, weight);
        }
        let _ = cr.show_text(&t);
        if face.is_some() {
            cr.set_font_face(&own);
        }
    }
}

/// The advance of the text as show_fb draws it
pub fn width_fb(cr: &Cr, s: &str) -> f64 {
    let own = current_face(cr);
    let mut w = 0.0;
    for (face, t) in runs(cr, s) {
        if let Some(f) = face {
            let (_, slant, weight) = described(&own);
            cr.select_font_face(f, slant, weight);
        }
        w += cr.text_extents(&t).map(|e| e.x_advance()).unwrap_or(0.0);
        if face.is_some() {
            cr.set_font_face(&own);
        }
    }
    w
}

/// Plain text, with any address written out in it (http://, https://) a link to itself
fn plain(text: String, base: Kind, out: &mut Vec<Span>) {
    let mut rest = text.as_str();
    while let Some(a) = rest.find("https://").or_else(|| rest.find("http://")) {
        let a = [rest.find("https://"), rest.find("http://")].into_iter().flatten().min().unwrap_or(a);
        let len = rest[a..].find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')).unwrap_or(rest.len() - a);
        // a sentence's own end is not the address's
        let url = rest[a..a + len].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '\'']);
        if a > 0 {
            out.push(Span { text: rest[..a].to_string(), kind: base, url: None });
        }
        out.push(Span { text: url.to_string(), kind: if matches!(base, Kind::Head(_)) { base } else { Kind::Link }, url: Some(url.to_string()) });
        rest = &rest[a + url.len()..];
    }
    if !rest.is_empty() {
        out.push(Span { text: rest.to_string(), kind: base, url: None });
    }
}

/// Inline marks: `code`, **bold**, [text](url).
fn inline(text: &str, base: Kind) -> Vec<Span> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let flush = |cur: &mut String, out: &mut Vec<Span>| {
        if !cur.is_empty() {
            plain(std::mem::take(cur), base, out);
        }
    };
    while i < chars.len() {
        let rest: String = chars[i..].iter().collect();
        if chars[i] == '`' {
            if let Some(end) = rest[1..].find('`') {
                flush(&mut cur, &mut out);
                out.push(Span { text: rest[1..1 + end].to_string(), kind: Kind::Code, url: None });
                i += rest[..end + 2].chars().count();
                continue;
            }
        }
        if rest.starts_with("**") {
            if let Some(end) = rest[2..].find("**") {
                flush(&mut cur, &mut out);
                out.push(Span { text: rest[2..2 + end].to_string(), kind: if matches!(base, Kind::Head(_)) { base } else { Kind::Bold }, url: None });
                i += rest[..end + 4].chars().count();
                continue;
            }
        }
        if rest.starts_with("~~") {
            if let Some(end) = rest[2..].find("~~") {
                flush(&mut cur, &mut out);
                out.push(Span { text: rest[2..2 + end].to_string(), kind: Kind::Strike, url: None });
                i += rest[..end + 4].chars().count();
                continue;
            }
        }
        if chars[i] == '*' && !rest.starts_with("**") && !rest[1..].starts_with(' ') {
            // Find matching single '*' (skipping '**' pairs inside)
            let bytes = rest.as_bytes();
            let mut j = 1;
            let mut found = None;
            while j < bytes.len() {
                if bytes[j] == b'*' {
                    if j + 1 < bytes.len() && bytes[j + 1] == b'*' {
                        j += 2;
                        continue;
                    }
                    if j > 1 && bytes[j - 1] != b' ' {
                        found = Some(j);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(end) = found {
                flush(&mut cur, &mut out);
                let inner_base = if matches!(base, Kind::Head(_)) { base } else { Kind::Italic };
                out.extend(inline(&rest[1..end], inner_base));
                i += rest[..end + 1].chars().count();
                continue;
            }
        }
        if chars[i] == '[' {
            if let Some(close) = rest.find("](") {
                if let Some(end) = rest[close..].find(')') {
                    flush(&mut cur, &mut out);
                    out.push(Span { text: rest[1..close].to_string(), kind: Kind::Link, url: Some(rest[close + 2..close + end].trim().to_string()) });
                    i += rest[..close + end + 1].chars().count();
                    continue;
                }
            }
        }
        cur.push(chars[i]);
        i += 1;
    }
    flush(&mut cur, &mut out);
    out
}

/// Spans wrapped to `max` wide lines (words kept whole where they fit).
fn wrap_spans(cr: &Cr, st: &Style, spans: Vec<Span>, max: f64) -> Vec<Vec<Span>> {
    // the words, each with its style (the space after a word belongs to it)
    let mut words: Vec<Span> = Vec::new();
    for s in spans {
        let mut w = String::new();
        for c in s.text.chars() {
            w.push(c);
            if c == ' ' {
                words.push(Span { text: std::mem::take(&mut w), kind: s.kind, url: s.url.clone() });
            }
        }
        if !w.is_empty() {
            words.push(Span { text: w, kind: s.kind, url: s.url.clone() });
        }
    }
    let mut lines: Vec<Vec<Span>> = vec![];
    let mut line: Vec<Span> = vec![];
    let mut x = 0.0;
    for wd in words {
        let ww = width_of(cr, st, wd.kind, wd.text.trim_end());
        if x + ww <= max || (line.is_empty() && ww <= max) {
            x += width_of(cr, st, wd.kind, &wd.text);
            line.push(wd);
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        if ww <= max {
            x = width_of(cr, st, wd.kind, &wd.text);
            line.push(wd);
        } else {
            // a word longer than the line: split it where it must
            let mut part = String::new();
            for c in wd.text.chars() {
                part.push(c);
                if width_of(cr, st, wd.kind, &part) > max && part.chars().count() > 1 {
                    let last = part.pop().unwrap_or(' ');
                    lines.push(vec![Span { text: std::mem::take(&mut part), kind: wd.kind, url: wd.url.clone() }]);
                    part.push(last);
                }
            }
            x = width_of(cr, st, wd.kind, &part);
            line.push(Span { text: part, kind: wd.kind, url: wd.url.clone() });
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Lay markdown out to `width`.
pub fn layout(cr: &Cr, src: &str, width: f64, st: &Style) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let lh = st.size * 1.42;
    let mut in_code = false;
    // the fence's language (highlighted when it names one), and a /* comment */ open across lines
    let mut lang = String::new();
    let mut in_comment = false;
    let blocks = join_blocks(src);
    let mut i = 0;
    while i < blocks.len() {
        let raw = &blocks[i];
        i += 1;
        let t = raw.trim_end();
        // a table: a row of cells, a rule under it, then rows
        if !in_code && t.trim_start().starts_with('|') && blocks.get(i).is_some_and(|n| is_table_rule(n)) {
            let mut rows = vec![table_cells(t)];
            i += 1;
            while i < blocks.len() && blocks[i].trim_start().starts_with('|') {
                rows.push(table_cells(&blocks[i]));
                i += 1;
            }
            out.extend(layout_table(cr, &rows, width, st));
            out.push(Line::text(vec![], 0.0, st.size * 0.45));
            continue;
        }
        if t.trim_start().starts_with("```") {
            in_code = !in_code;
            lang = if in_code { t.trim_start()[3..].trim().to_ascii_lowercase() } else { String::new() };
            in_comment = false;
            out.push(Line::text(vec![], 0.0, st.size * 0.35));
            continue;
        }
        if in_code {
            let text = t.replace('\t', "    ");
            let spans = if !lang.is_empty() && lang != "text" && !text.is_empty() {
                highlight(&text, &lang, &mut in_comment)
            } else {
                vec![Span { text: if text.is_empty() { " ".into() } else { text }, kind: Kind::Code, url: None }]
            };
            for l in wrap_spans(cr, st, spans, width - 20.0) {
                out.push(Line { code: true, ..Line::text(l, 10.0, lh) });
            }
            continue;
        }
        let s = t.trim_start();
        if s.is_empty() {
            out.push(Line::text(vec![], 0.0, st.size * 0.55));
            continue;
        }
        let lead = (t.len() - s.len()) as f64;
        // a heading
        let hashes = s.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && s[hashes..].starts_with(' ') {
            let n = hashes.min(4) as u8;
            let mut text = s[hashes + 1..].trim().to_string();
            if st.upper_heads {
                text = text.to_uppercase();
            }
            let k = [1.55, 1.35, 1.18, 1.06][(n - 1) as usize];
            for l in wrap_spans(cr, st, inline(&text, Kind::Head(n)), width) {
                out.push(Line::text(l, 0.0, st.size * k * 1.45));
            }
            continue;
        }
        // a list item: task-list checkbox (- [x] / - [ ]), bullet, or numbered
        let num = s.chars().take_while(|c| c.is_ascii_digit()).count();
        let (check, marker, body) = if let Some(b) = s.strip_prefix("- [x] ").or_else(|| s.strip_prefix("- [X] ")).or_else(|| s.strip_prefix("* [x] ")).or_else(|| s.strip_prefix("* [X] ")) {
            (Some(true), None, b)
        } else if let Some(b) = s.strip_prefix("- [ ] ").or_else(|| s.strip_prefix("* [ ] ")) {
            (Some(false), None, b)
        } else if s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ") {
            (None, Some("•".to_string()), &s[2..])
        } else if num > 0 && s[num..].starts_with(". ") {
            (None, Some(s[..num + 1].to_string()), &s[num + 2..])
        } else {
            (None, None, s)
        };
        if check.is_some() || marker.is_some() {
            let indent = 8.0 + (lead / 2.0).floor() * 16.0 + 20.0;
            let lines = wrap_spans(cr, st, inline(body, Kind::Plain), width - indent);
            for (k, mut l) in lines.into_iter().enumerate() {
                if k == 0 {
                    if let Some(done) = check {
                        out.push(Line { check: Some(done), ..Line::text(l, indent, lh) });
                    } else if let Some(ref m) = marker {
                        l.insert(0, Span { text: format!("{m}\u{2009}"), kind: Kind::Plain, url: None });
                        out.push(Line::text(l, indent - 16.0, lh));
                    }
                } else {
                    out.push(Line::text(l, indent, lh));
                }
            }
            continue;
        }
        if let Some(q) = s.strip_prefix('>') {
            for l in wrap_spans(cr, st, inline(q.trim_start(), Kind::Quote), width - 18.0) {
                out.push(Line { quote: true, ..Line::text(l, 16.0, lh) });
            }
            continue;
        }
        for l in wrap_spans(cr, st, inline(s, Kind::Plain), width) {
            out.push(Line::text(l, 0.0, lh));
        }
    }
    // no blank space at the end
    // (a table row keeps its text in its cells, not its spans: it is not blank)
    while out.last().is_some_and(|l| l.spans.is_empty() && l.cells.is_empty()) {
        out.pop();
    }
    out
}

/// Source lines with soft-wrapped ones joined (markdown: a line that continues a paragraph or a list item belongs to
/// it); code blocks, tables, headings, list items, quotes and blank lines stay their own.
fn join_blocks(src: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut in_code = false;
    let mut joinable = false; // the last line may take a continuation
    for raw in src.lines() {
        let t = raw.trim_end();
        let s = t.trim_start();
        if s.starts_with("```") {
            in_code = !in_code;
            out.push(t.to_string());
            joinable = false;
            continue;
        }
        if in_code {
            out.push(t.to_string());
            continue;
        }
        let num = s.chars().take_while(|c| c.is_ascii_digit()).count();
        let starts_block = s.is_empty()
            || s.starts_with('#')
            || s.starts_with('|')
            || s.starts_with('>')
            || s.starts_with("- ")
            || s.starts_with("* ")
            || s.starts_with("+ ")
            || (num > 0 && s[num..].starts_with(". "))
            || s.chars().all(|c| c == '-' || c == '=' || c == '*') && s.len() >= 3;
        if !starts_block && joinable {
            if let Some(last) = out.last_mut() {
                last.push(' ');
                last.push_str(s);
                continue;
            }
        }
        out.push(t.to_string());
        joinable = !s.is_empty() && !s.starts_with('#') && !s.starts_with('|');
    }
    out
}

pub fn height(lines: &[Line]) -> f64 {
    lines.iter().map(|l| l.h).sum()
}

/// Draw one line with its top at y (in `width`, for a code block's background).
/// Draws a line; gives back where its links are (x, y, w, h, the address), to be made tappable
pub fn draw_line(cr: &Cr, l: &Line, x: f64, y: f64, width: f64, st: &Style) -> Vec<(f64, f64, f64, f64, String)> {
    let mut links = Vec::new();
    if !l.cells.is_empty() {
        let tw = l.table_w.min(width);
        if l.header {
            cr.set_source_rgba(st.accent.0, st.accent.1, st.accent.2, 0.22);
            cr.rectangle(x, y, tw, l.h);
            let _ = cr.fill();
        }
        cr.set_source_rgba(st.dim.0, st.dim.1, st.dim.2, if l.header { 0.9 } else { 0.35 });
        cr.rectangle(x, y + l.h - 1.0, tw, 1.0);
        let _ = cr.fill();
        let lh = st.size * 1.42;
        for (cx, _, lines) in &l.cells {
            for (k, spans) in lines.iter().enumerate() {
                let mut px = x + cx + 7.0;
                let base = y + 4.0 + k as f64 * lh + lh * 0.72;
                for s in spans {
                    set_font(cr, st, s.kind);
                    let c = match s.kind {
                        Kind::Link => st.link,
                        _ => st.text,
                    };
                    cr.set_source_rgb(c.0, c.1, c.2);
                    cr.move_to(px, base);
                    show_fb(cr, &s.text);
                    let w = width_fb(cr, &s.text);
                    if let Some(u) = &s.url {
                        links.push((px, base - lh * 0.75, w, lh, u.clone()));
                    }
                    px += w;
                }
            }
        }
        return links;
    }
    if l.code {
        cr.set_source_rgb(st.code_bg.0, st.code_bg.1, st.code_bg.2);
        cr.rectangle(x, y, width, l.h);
        let _ = cr.fill();
    }
    if l.quote {
        cr.set_source_rgb(st.accent.0, st.accent.1, st.accent.2);
        cr.rectangle(x + 2.0, y + 2.0, 3.0, l.h - 4.0);
        let _ = cr.fill();
    }
    if let Some(done) = l.check {
        let bs = (st.size * 0.85).clamp(10.0, 16.0);
        let bx = x + l.x - bs - 6.0;
        let by = y + (l.h - bs) * 0.52;
        cr.rectangle(bx, by, bs, bs);
        if done {
            cr.set_source_rgb(0.47, 0.77, 0.60);
            let _ = cr.fill();
            cr.set_source_rgb(0.05, 0.06, 0.08);
            cr.set_line_width(2.0);
            cr.move_to(bx + bs * 0.22, by + bs * 0.52);
            cr.line_to(bx + bs * 0.44, by + bs * 0.74);
            cr.line_to(bx + bs * 0.80, by + bs * 0.26);
            let _ = cr.stroke();
        } else {
            cr.set_source_rgb(st.dim.0, st.dim.1, st.dim.2);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        }
    }
    let mut cx = x + l.x;
    let base = y + l.h * 0.72;
    for s in &l.spans {
        set_font(cr, st, s.kind);
        let c = match s.kind {
            Kind::Head(_) => st.accent,
            Kind::Link => st.link,
            Kind::Quote | Kind::Strike => st.dim,
            Kind::Hl(k) => hl_color(k, st),
            _ => st.text,
        };
        cr.set_source_rgb(c.0, c.1, c.2);
        cr.move_to(cx, base);
        show_fb(cr, &s.text);
        let w = width_fb(cr, &s.text);
        if s.kind == Kind::Strike {
            let sy = base - st.size * 0.30;
            cr.set_line_width(1.2);
            cr.move_to(cx, sy);
            cr.line_to(cx + w, sy);
            let _ = cr.stroke();
        }
        if let Some(u) = &s.url {
            // underlined, and tappable
            cr.set_line_width(1.0);
            cr.move_to(cx, base + 2.5);
            cr.line_to(cx + w.max(1.0) - if s.text.ends_with(' ') { width_fb(cr, " ") } else { 0.0 }, base + 2.5);
            let _ = cr.stroke();
            links.push((cx, y, w, l.h, u.clone()));
        }
        cx += w;
    }
    links
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[test]
    fn a_character_the_body_face_lacks_is_drawn_from_a_fallback_face() {
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 50).unwrap();
        let cr = Cr::new(&surf).unwrap();
        cr.select_font_face("Arial", FontSlant::Normal, FontWeight::Normal);
        cr.set_font_size(15.0);
        // plain text: one run in its own face
        assert_eq!(runs(&cr, "live tool call"), vec![(None, "live tool call".to_string())]);
        let r = runs(&cr, "live tool call ✅, ok");
        let emoji = r.iter().find(|(_, t)| t.contains('✅')).expect("the emoji's run");
        // where a fallback face on this machine has it, it is drawn from that face (else the body face's box)
        if FALLBACK.iter().any(|f| {
            cr.select_font_face(f, FontSlant::Normal, FontWeight::Normal);
            has(&cr, '✅')
        }) {
            assert!(emoji.0.is_some(), "{r:?}");
        }
        cr.select_font_face("Arial", FontSlant::Normal, FontWeight::Normal);
        assert!(width_fb(&cr, "a ✅ b") > width_fb(&cr, "a  b"));
    }
}

/// A code token's colour (LCARS-ish: keywords orange, strings green, numbers lilac, types blue, calls amber)
fn hl_color(k: u8, st: &Style) -> Rgb {
    match k {
        1 => (0.91, 0.49, 0.27),
        2 => (0.47, 0.77, 0.60),
        3 => (0.72, 0.63, 0.87),
        4 => st.dim,
        5 => (0.51, 0.62, 0.82),
        6 => (0.95, 0.68, 0.39),
        _ => st.text,
    }
}

const KEYWORDS: &[&str] = &[
    "const", "let", "var", "function", "return", "if", "else", "for", "while", "do", "break", "continue", "new", "class",
    "extends", "implements", "interface", "type", "enum", "import", "export", "from", "as", "of", "in", "instanceof",
    "typeof", "void", "delete", "try", "catch", "finally", "throw", "switch", "case", "default", "this", "super", "null",
    "undefined", "true", "false", "async", "await", "yield", "static", "public", "private", "protected", "readonly", "fn",
    "pub", "mut", "impl", "struct", "trait", "use", "mod", "match", "loop", "where", "self", "Self", "def", "lambda",
    "None", "True", "False", "elif", "pass", "with", "is", "not", "and", "or", "keyof", "declare", "namespace", "unsafe",
    "crate", "ref", "move", "dyn", "local", "then", "fi", "done", "esac", "echo",
];

/// One line of code as coloured tokens (a lexer for the C family, Python and shell: good enough to read by)
fn highlight(line: &str, lang: &str, in_comment: &mut bool) -> Vec<Span> {
    let hash_comment = matches!(lang, "py" | "python" | "sh" | "bash" | "shell" | "zsh" | "toml" | "yaml" | "yml");
    let cs: Vec<char> = line.chars().collect();
    let mut out: Vec<Span> = Vec::new();
    let mut push = |out: &mut Vec<Span>, text: String, k: u8| {
        if let Some(last) = out.last_mut() {
            if last.kind == Kind::Hl(k) {
                last.text.push_str(&text);
                return;
            }
        }
        out.push(Span { text, kind: Kind::Hl(k), url: None });
    };
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        let rest = |n: usize| cs[i..].iter().take(n).collect::<String>();
        if *in_comment {
            let start = i;
            while i < cs.len() && !(cs[i] == '*' && cs.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            if i < cs.len() {
                i += 2;
                *in_comment = false;
            }
            push(&mut out, cs[start..i.min(cs.len())].iter().collect(), 4);
            continue;
        }
        if (!hash_comment && rest(2) == "//") || (hash_comment && c == '#') {
            push(&mut out, cs[i..].iter().collect(), 4);
            break;
        }
        if !hash_comment && rest(2) == "/*" {
            *in_comment = true;
            push(&mut out, "/*".into(), 4);
            i += 2;
            continue;
        }
        if c == '"' || c == '\'' || c == '`' {
            let start = i;
            i += 1;
            while i < cs.len() && cs[i] != c {
                if cs[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(cs.len());
            push(&mut out, cs[start..i].iter().collect(), 2);
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '.' || cs[i] == '_') {
                i += 1;
            }
            push(&mut out, cs[start..i].iter().collect(), 3);
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_' || cs[i] == '$') {
                i += 1;
            }
            let w: String = cs[start..i].iter().collect();
            let next = cs[i..].iter().find(|c| **c != ' ');
            let k = if KEYWORDS.contains(&w.as_str()) {
                1
            } else if next == Some(&'(') {
                6
            } else if w.chars().next().is_some_and(|c| c.is_uppercase()) {
                5
            } else {
                0
            };
            push(&mut out, w, k);
            continue;
        }
        push(&mut out, c.to_string(), 0);
        i += 1;
    }
    out
}

#[cfg(test)]
mod hl_tests {
    use super::*;

    #[test]
    fn tokens_are_coloured() {
        let mut c = false;
        let s = highlight("const x: Foo = bar(1.5, \"a\") // hi", "ts", &mut c);
        let kind_of = |t: &str| s.iter().find(|s| s.text.contains(t)).map(|s| s.kind);
        assert_eq!(kind_of("const"), Some(Kind::Hl(1)));
        assert_eq!(kind_of("Foo"), Some(Kind::Hl(5)));
        assert_eq!(kind_of("bar"), Some(Kind::Hl(6)));
        assert_eq!(kind_of("1.5"), Some(Kind::Hl(3)));
        assert_eq!(kind_of("\"a\""), Some(Kind::Hl(2)));
        assert_eq!(kind_of("// hi"), Some(Kind::Hl(4)));
        // a block comment carries to the next line
        highlight("x /* open", "ts", &mut c);
        assert!(c);
        let s = highlight("still */ y", "ts", &mut c);
        assert_eq!(s[0].kind, Kind::Hl(4));
        assert!(!c);
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn links_keep_where_they_go() {
        let sp = inline("see [the docs](https://x.y/a) or https://z.w/b. done", Kind::Plain);
        let urls: Vec<_> = sp.iter().filter_map(|s| s.url.clone()).collect();
        assert_eq!(urls, vec!["https://x.y/a".to_string(), "https://z.w/b".to_string()]);
        assert!(sp.iter().any(|s| s.text == "the docs" && s.kind == Kind::Link));
        assert!(sp.iter().any(|s| s.text.starts_with(". done")));
    }
}
