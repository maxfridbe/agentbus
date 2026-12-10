//! The server and keys, typed or pasted into the panel itself: for systems where the bus's files cannot be put in place
//! by hand or by a script (a phone, a locked-down Windows machine). TEST AND SAVE tries them, writes the same files
//! setup.sh would (credentials, signing keys, nodes) and starts the panel again.

use super::*;

const NAME: usize = 0;
const SERVERS: usize = 1;
const PERSONAL: usize = 2;
const WORK: usize = 3;
const OTHER: usize = 4;
const FIELDS: [(&str, &str, bool); 5] = [
    ("NAME", "this device is on the bus as panel.<name>", false),
    ("RABBITMQ", "one or more server addresses, a space between", false),
    ("PERSONAL", "personal space password (blank to omit)", true),
    ("WORK", "work space password (blank to omit)", true),
    ("OTHER SPACES", "extra spaces as name:password (e.g. bob:secret)", true),
];

#[derive(Default)]
pub(crate) struct Form {
    text: [String; 5],
    focus: usize,
    caret: usize,
    note: String,
    busy: bool,
}

fn read(name: &str) -> String {
    fs::read_to_string(bus_dir().join(name)).map(|t| t.trim().to_string()).unwrap_or_default()
}

/// Written for this user alone
fn write(name: &str, value: &str) -> std::io::Result<()> {
    let path = bus_dir().join(name);
    if value.is_empty() {
        let _ = fs::remove_file(path);
        return Ok(());
    }
    fs::write(&path, format!("{value}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn clean_name(n: &str) -> String {
    let c: String = n.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    c.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-").chars().take(32).collect()
}

fn servers(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn parse_spaces(personal: &str, work: &str, other: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if !personal.trim().is_empty() {
        out.push(("personal".into(), personal.trim().to_string()));
    }
    if !work.trim().is_empty() {
        out.push(("work".into(), work.trim().to_string()));
    }
    for tok in other.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = tok.split_once(':') {
            let sp = clean_name(k);
            let pw = v.trim();
            if !sp.is_empty() && !pw.is_empty() && !RESERVED_CONFIG_KEYS.contains(&sp.as_str()) {
                out.push((sp, pw.to_string()));
            }
        }
    }
    out
}

impl App {
    pub(crate) fn open_form(&mut self) {
        let (mut srvs, mut personal, mut work, mut extras) = (Vec::new(), String::new(), String::new(), Vec::new());
        if let Some(obj) = load_json_config() {
            if let Some(rmq) = obj.get("rabbitmq") {
                match rmq {
                    serde_json::Value::Array(arr) => {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                srvs.push(s.to_string());
                            }
                        }
                    }
                    serde_json::Value::String(s) => srvs.push(s.clone()),
                    _ => {}
                }
            }
            for (k, v) in &obj {
                if RESERVED_CONFIG_KEYS.contains(&k.as_str()) {
                    continue;
                }
                let Some(pw) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
                match k.as_str() {
                    "personal" => personal = pw.to_string(),
                    "work" => work = pw.to_string(),
                    _ => extras.push(format!("{k}:{pw}")),
                }
            }
        } else {
            srvs = read("nodes").lines().filter(|l| !l.trim_start().starts_with('#')).filter_map(|l| l.split_whitespace().nth(1).map(str::to_string)).collect();
        }
        let text = [host_label(), srvs.join(" "), personal, work, extras.join(" ")];
        self.form = Some(Form { text, focus: SERVERS, caret: 0, ..Default::default() });
        self.form_focus(SERVERS);
        self.menu_open = false;
        self.viewer = None;
        self.qa = None;
        self.needs_redraw = true;
    }

    fn form_focus(&mut self, i: usize) {
        if let Some(f) = &mut self.form {
            f.focus = i.min(FIELDS.len() - 1);
            f.caret = f.text[f.focus].len();
        }
    }

    /// An edit of the line, made on the focused field instead
    pub(crate) fn form_edit(&mut self, edit: impl FnOnce(&mut App)) {
        let Some((i, text, caret)) = self.form.as_mut().map(|f| (f.focus, std::mem::take(&mut f.text[f.focus]), f.caret)) else { return };
        let line = std::mem::replace(&mut self.input, text);
        let line_caret = std::mem::replace(&mut self.caret, caret);
        let attach = self.attach.take();
        let rows = std::mem::take(&mut *self.input_rows.borrow_mut());
        edit(self);
        *self.input_rows.borrow_mut() = rows;
        self.attach = attach;
        let text = std::mem::replace(&mut self.input, line);
        let caret = std::mem::replace(&mut self.caret, line_caret);
        if let Some(f) = &mut self.form {
            f.text[i] = text.replace(['\n', '\r'], " ");
            f.caret = caret.min(f.text[i].len());
        }
        self.needs_redraw = true;
    }

    pub(crate) fn form_key(&mut self, ev: KeyEvent) {
        match ev.keysym {
            Keysym::Escape => self.form_close(),
            Keysym::Return | Keysym::KP_Enter | Keysym::Tab | Keysym::Down => {
                let i = self.form.as_ref().map_or(0, |f| f.focus);
                self.form_focus((i + 1) % FIELDS.len());
            }
            Keysym::Up => {
                let i = self.form.as_ref().map_or(0, |f| f.focus);
                self.form_focus((i + FIELDS.len() - 1) % FIELDS.len());
            }
            _ => self.form_edit(|app| app.key_inner(ev)),
        }
        self.needs_redraw = true;
    }

    /// Without a bus there is nothing behind the form to go back to
    pub(crate) fn form_close(&mut self) {
        if credentials().is_some() {
            self.form = None;
            self.osk = false;
        }
        self.needs_redraw = true;
    }

    pub(crate) fn form_click(&mut self, hit: &Hit) {
        match hit {
            Hit::BusForm => self.open_form(),
            Hit::FormField(i) => {
                self.form_focus(*i);
            }
            Hit::FormPaste(i) => {
                self.form_focus(*i);
                if let Some(f) = &mut self.form {
                    f.text[*i].clear();
                    f.caret = 0;
                }
                self.form_edit(|app| app.paste());
                // the whole file pasted into one field: all of them filled from it
                let whole = self.form.as_ref().map(|f| f.text[*i].clone()).filter(|t| bus_file(t).is_some());
                if let Some(t) = whole {
                    if let Some(f) = &mut self.form {
                        f.text[*i].clear();
                    }
                    self.form_fill(&t);
                } else if let Some(f) = &mut self.form {
                    f.text[*i] = f.text[*i].trim().to_string();
                    f.caret = f.text[*i].len();
                }
            }
            Hit::FormFile => self.form_file(),
            Hit::FormOpen => {
                #[cfg(droid)]
                android::pick_file();
            }
            Hit::FormSave => self.form_save(),
            Hit::FormClose => self.form_close(),
            _ => {}
        }
        self.needs_redraw = true;
    }

    /// The fields from a bus config JSON (`{rabbitmq, personal, work, ...}`)
    pub(crate) fn form_fill(&mut self, text: &str) {
        let Some(f) = &mut self.form else { return };
        let Some(v) = bus_file(text) else {
            f.note = if text.trim().is_empty() { "the clipboard is empty".into() } else { "that is not a bus config JSON (setup.sh phone makes one)".into() };
            return;
        };
        if let Some(obj) = v.as_object() {
            if let Some(rmq) = obj.get("rabbitmq") {
                f.text[SERVERS] = match rmq {
                    serde_json::Value::Array(arr) => arr.iter().filter_map(|n| n.as_str()).collect::<Vec<_>>().join(" "),
                    serde_json::Value::String(s) => s.clone(),
                    _ => String::new(),
                };
                f.text[PERSONAL].clear();
                f.text[WORK].clear();
                let mut extras = Vec::new();
                for (k, val) in obj {
                    if RESERVED_CONFIG_KEYS.contains(&k.as_str()) {
                        continue;
                    }
                    let Some(pw) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
                    match k.as_str() {
                        "personal" => f.text[PERSONAL] = pw.to_string(),
                        "work" => f.text[WORK] = pw.to_string(),
                        _ => extras.push(format!("{k}:{pw}")),
                    }
                }
                f.text[OTHER] = extras.join(" ");
                f.caret = f.text[f.focus].len();
                f.note = "filled in: TEST AND SAVE".into();
                return;
            }
        }
        let nodes: Vec<&str> = v["nodes"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).collect();
        f.text[SERVERS] = nodes.join(" ");
        f.caret = f.text[f.focus].len();
        f.note = "filled server(s); enter space password(s) and TEST AND SAVE".into();
    }

    fn form_file(&mut self) {
        let line = std::mem::take(&mut self.input);
        let (caret, attach) = (std::mem::take(&mut self.caret), self.attach.take());
        self.paste();
        let pasted = std::mem::replace(&mut self.input, line);
        self.caret = caret;
        self.attach = attach;
        self.form_fill(&pasted);
    }

    fn form_save(&mut self) {
        let Some(f) = &mut self.form else { return };
        for t in &mut f.text {
            *t = t.trim().to_string();
        }
        let nodes = servers(&f.text[SERVERS]);
        let spaces = parse_spaces(&f.text[PERSONAL], &f.text[WORK], &f.text[OTHER]);
        if nodes.is_empty() || spaces.is_empty() {
            f.note = "needed: a rabbitmq server and at least one space password".into();
            return;
        }
        if f.busy {
            return;
        }
        f.busy = true;
        f.note = "trying...".into();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Tried(try_login(&nodes, &spaces)));
        });
    }

    pub(crate) fn form_tried(&mut self, result: Result<(), String>) {
        let Some(f) = &mut self.form else { return };
        f.busy = false;
        if let Err(why) = result {
            f.note = format!("no: {why}");
            play(Snd::Denied);
            self.needs_redraw = true;
            return;
        }
        let name = clean_name(&f.text[NAME]);
        let srvs = servers(&f.text[SERVERS]);
        let spaces = parse_spaces(&f.text[PERSONAL], &f.text[WORK], &f.text[OTHER]);
        let mut obj = serde_json::Map::new();
        if srvs.len() == 1 {
            obj.insert("rabbitmq".into(), serde_json::Value::String(srvs[0].clone()));
        } else {
            obj.insert("rabbitmq".into(), serde_json::json!(srvs));
        }
        for (sp, pw) in &spaces {
            obj.insert(sp.clone(), serde_json::Value::String(pw.clone()));
        }
        let json = serde_json::to_string_pretty(&serde_json::Value::Object(obj)).unwrap_or_default();
        let written = fs::create_dir_all(bus_dir())
            .and_then(|_| write("host-label", &name))
            .and_then(|_| write("config.json", &json));
        match written {
            Ok(()) => {
                f.note = "saved: starting again".into();
                #[cfg(api_bus)]
                sys::restart(self);
            }
            Err(e) => f.note = format!("not saved: {e}"),
        }
        self.needs_redraw = true;
    }

    /// The form takes the Fill, as the menu does
    pub(crate) fn paint_form(&self, cr: &Cr, fx: f64, fy: f64, fw: f64, fh: f64) {
        let Some(f) = &self.form else { return };
        let face = LCARS_FONT;
        let narrow = fw < 520.0;
        let pad = if narrow { 12.0 } else { 34.0 };
        let (mx, mw) = (fx + pad, fw - 2.0 * pad);
        let osk_h = self.osk_h();
        let _ = cr.save();
        cr.rectangle(fx, fy, fw, fh);
        let _ = cr.clip();
        cr.rectangle(fx, fy, fw, fh);
        set(cr, BLACK);
        let _ = cr.fill();
        font(cr, face, 24.0, false);
        set(cr, AMBER);
        cr.move_to(mx, fy + 30.0);
        let _ = show_m(cr, "SERVER AND KEYS");
        // rows share the height the keyboard leaves
        let room = fh - 40.0 - 100.0 - osk_h;
        let row = (room / FIELDS.len() as f64).clamp(34.0, 62.0);
        let box_h = (row - 18.0).clamp(24.0, 40.0);
        let mut y = fy + 40.0;
        let paste_w = 70.0;
        for (i, (label, hint, secret)) in FIELDS.iter().enumerate() {
            font(cr, face, 13.0, false);
            set(cr, AMBER);
            cr.move_to(mx, y + 12.0);
            let _ = show_m(cr, &ellipsize(cr, &format!("{label}  ·  {}", hint.to_uppercase()), mw));
            let bw = mw - paste_w - GUT;
            let by = y + 15.0;
            rounded_corners(cr, mx, by, bw, box_h, [12.0, 0.0, 0.0, 12.0]);
            set(cr, SURFACE2);
            let _ = cr.fill_preserve();
            set(cr, if f.focus == i { AMBER } else { DIM });
            cr.set_line_width(if f.focus == i { 2.0 } else { 1.0 });
            let _ = cr.stroke();
            self.hit(mx, by, bw, box_h, Hit::FormField(i));
            font(cr, body(), 15.0, false);
            let shown = if *secret { "•".repeat(f.text[i].chars().count()) } else { f.text[i].clone() };
            // the end of a long value is what shows (where it is typed)
            let mut from = 0;
            while from < shown.len() && text_w(cr, &shown[from..]) > bw - 24.0 {
                from += shown[from..].chars().next().map_or(1, char::len_utf8);
            }
            set(cr, TEXT);
            cr.move_to(mx + 10.0, by + box_h / 2.0 + 5.0);
            let _ = show_m(cr, &shown[from..]);
            if f.focus == i {
                let before = f.text[i][..f.caret.min(f.text[i].len())].chars().count();
                let upto: String = shown.chars().take(before).collect();
                let cx = mx + 10.0 + text_w(cr, upto.get(from.min(upto.len())..).unwrap_or(""));
                set(cr, AMBER);
                cr.rectangle(cx, by + 5.0, 2.0, box_h - 10.0);
                let _ = cr.fill();
            }
            self.form_button(cr, mx + mw - paste_w, by, paste_w, box_h, "PASTE", ROSE, Hit::FormPaste(i));
            y += row;
        }
        let mut x = mx;
        let buttons = [
            ("PASTE CONFIG", LILAC, Hit::FormFile),
            ("KEYS", if self.osk { AMBER } else { LILAC }, Hit::Keys),
            #[cfg(droid)]
            ("OPEN CONFIG", LILAC, Hit::FormOpen),
            ("BACK", BLUE, Hit::FormClose),
            ("TEST AND SAVE", GREEN, Hit::FormSave),
        ];
        let mut by = y + 6.0;
        font(cr, face, 15.0, false);
        for (label, color, hit) in buttons {
            let bw = text_w(cr, label) + 28.0;
            if x + bw > mx + mw {
                x = mx;
                by += 34.0 + GUT;
            }
            self.form_button(cr, x, by, bw, 34.0, label, color, hit);
            x += bw + GUT;
        }
        font(cr, body(), 13.0, false);
        set(cr, AMBER);
        cr.move_to(mx, by + 52.0);
        let _ = show_m(cr, &ellipsize(cr, &f.note, mw));
        if self.osk {
            self.paint_osk(cr, mx, fy + fh - 6.0 - osk_h, mw);
        }
        let _ = cr.restore();
    }

    #[allow(clippy::too_many_arguments)]
    fn form_button(&self, cr: &Cr, x: f64, y: f64, w: f64, h: f64, label: &str, color: (f64, f64, f64), hit: Hit) {
        rounded(cr, x, y, w, h, h / 2.0);
        set(cr, color);
        let _ = cr.fill();
        self.flash_r(cr, x, y, w, h, [h / 2.0; 4]);
        self.hit(x, y, w, h, hit);
        font(cr, LCARS_FONT, 15.0, false);
        set(cr, BLACK);
        cr.move_to(x + (w - text_w(cr, label)) / 2.0, y + h / 2.0 + 6.0);
        let _ = show_m(cr, label);
    }
}

/// Does one of the servers answer and take each space's `agents-<space>` login?
fn try_login(nodes: &[String], spaces: &[(String, String)]) -> Result<(), String> {
    use base64::Engine as _;
    let mut last = String::from("no server");
    for raw in nodes {
        let host = parse_rabbitmq_host(raw);
        if host.is_empty() {
            continue;
        }
        let mut answered = Ok(());
        for (sp, pw) in spaces {
            let derived = derive_space_keys(sp, pw).0;
            let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("agents-{sp}:{derived}")));
            if let Err(e) = get_json(&host, &format!("/queues/{sp}?columns=name"), &auth) {
                answered = Err(format!("{host}, {sp} space: {e}"));
                break;
            }
        }
        match answered {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// A bus config's contents out of whatever was copied: the JSON in it, with the changes a phone's viewer or clipboard may
/// have made (curly quotes, odd spaces) undone
fn bus_file(text: &str) -> Option<serde_json::Value> {
    let text: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{feff}' | '\u{200b}'))
        .map(|c| match c {
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{ff02}' => '"',
            '\u{a0}' | '\u{2007}' | '\u{202f}' => ' ',
            c => c,
        })
        .collect();
    let json = text.get(text.find('{')?..=text.rfind('}')?)?;
    // (a viewer that wraps long lines puts line breaks inside the strings: dropped)
    let v: serde_json::Value = serde_json::from_str(json).or_else(|_| serde_json::from_str(&json.replace(['\r', '\n'], ""))).ok()?;
    let is_new = v.get("rabbitmq").is_some();
    let is_legacy = v["nodes"].is_array() && v["user"].is_string();
    (is_new || is_legacy).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::bus_file;

    #[test]
    fn bus_files_as_copied() {
        let modern = "{\n  \"rabbitmq\": \"100.0.0.1\",\n  \"personal\": \"p\",\n  \"bob\": \"b\"\n}\n";
        assert_eq!(bus_file(modern).unwrap()["bob"], "b");
        let plain = "{\n  \"nodes\": [\"100.0.0.1\", \"node2\"],\n  \"user\": \"agents\",\n  \"pass\": \"p\"\n}\n";
        assert_eq!(bus_file(plain).unwrap()["user"], "agents");
        assert!(bus_file(&format!("\u{feff}file:\n{plain}")).is_some());
        assert!(bus_file(&plain.replace('"', "\u{201c}").replace("  ", "\u{a0}\u{a0}")).is_some());
        assert_eq!(bus_file(&plain.replace("agents", "age\nnts")).unwrap()["user"], "agents");
        assert!(bus_file("RMQ_USER=agents").is_none());
        assert!(bus_file("{\"a\": 1}").is_none());
    }
}
