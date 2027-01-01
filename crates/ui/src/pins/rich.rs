use egui::{text::LayoutJob, Align, Color32, FontId, Stroke, TextFormat, Ui};

pub(super) struct Document {
    pub html: String,
    pub plain: String,
    pub ignore: bool,
    job: LayoutJob,
    links: Vec<(std::ops::Range<usize>, String)>,
}

#[derive(Clone)]
struct Style {
    format: TextFormat,
    pre: bool,
    hidden: bool,
    link: Option<String>,
    ordered: Option<usize>,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            format: TextFormat {
                font_id: FontId::proportional(14.),
                color: Color32::BLACK,
                ..Default::default()
            },
            pre: false,
            hidden: false,
            link: None,
            ordered: None,
        }
    }
}

fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut remaining = text;
    while let Some((start, after)) = remaining.split_once('&') {
        out.push_str(start);
        remaining = after;
        if let Some(n) = after.bytes().take(14).position(|c| c == b';') {
            let name = &after[..n];
            let value = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                "copy" => Some('©'),
                "reg" => Some('®'),
                "trade" => Some('™'),
                "hellip" => Some('…'),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "ldquo" => Some('“'),
                "rdquo" => Some('”'),
                "lsquo" => Some('‘'),
                "rsquo" => Some('’'),
                "bull" => Some('•'),
                _ => name
                    .strip_prefix('#')
                    .and_then(|v| {
                        if let Some(hex) = v.strip_prefix(['x', 'X']) {
                            u32::from_str_radix(hex, 16).ok()
                        } else {
                            v.parse().ok()
                        }
                    })
                    .and_then(char::from_u32),
            };
            if let Some(ch) = value {
                out.push(ch);
                remaining = &after[n + 1..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(remaining);
    out
}

fn attr(mut source: &str, key: &str) -> Option<String> {
    loop {
        source = source.trim_start();
        if source.is_empty() {
            return None;
        }
        let end = source
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(source.len());
        let name = &source[..end];
        source = source[end..].trim_start();
        let Some(rest) = source.strip_prefix('=') else {
            continue;
        };
        source = rest.trim_start();
        let (value, remaining) = if let Some(quote @ ('"' | '\'')) = source.chars().next() {
            source[1..].split_once(quote)?
        } else {
            source
                .split_once(char::is_whitespace)
                .unwrap_or((source, ""))
        };
        source = remaining;
        if name.eq_ignore_ascii_case(key) {
            return Some(decode(value));
        }
    }
}
fn color(value: &str) -> Option<Color32> {
    let [r, g, b, a] = ritsukage_settings_core::pins::parse_pin_color(value)?;
    Some(Color32::from_rgba_unmultiplied(r, g, b, a))
}
fn weight(fmt: &mut TextFormat, value: f32) {
    fmt.coords.clear();
    fmt.coords.push(b"wght", value);
}
impl Style {
    fn apply(&mut self, tag: &str, attrs: &str) {
        let fmt = &mut self.format;
        match tag {
            "head" | "style" | "script" | "template" | "noscript" | "title" => self.hidden = true,
            "b" | "strong" | "th" => weight(fmt, 700.),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                weight(fmt, 700.);
                fmt.font_id.size =
                    [32., 24., 20., 16., 14., 12.][(tag.as_bytes()[1] - b'1') as usize];
            }
            "i" | "em" => fmt.italics = true,
            "u" | "ins" => fmt.underline = Stroke::new(1., fmt.color),
            "del" | "s" | "strike" => fmt.strikethrough = Stroke::new(1., fmt.color),
            "mark" => fmt.background = Color32::YELLOW,
            "sub" | "sup" => {
                fmt.font_id.size *= 0.75;
                fmt.valign = if tag == "sup" {
                    Align::TOP
                } else {
                    Align::BOTTOM
                };
            }
            "pre" | "code" | "kbd" => {
                self.pre |= tag == "pre";
                fmt.font_id = FontId::monospace(fmt.font_id.size);
                fmt.background = Color32::from_gray(240);
            }
            "ol" => self.ordered = Some(0),
            "ul" => self.ordered = None,
            "font" => {
                if let Some(c) = attr(attrs, "color").and_then(|s| color(&s)) {
                    fmt.color = c;
                }
            }
            "a" => {
                if let Some(url) = attr(attrs, "href").filter(|url| {
                    url.split_once(':').is_some_and(|(scheme, _)| {
                        matches!(
                            scheme.to_ascii_lowercase().as_str(),
                            "http" | "https" | "mailto"
                        )
                    })
                }) {
                    self.link = Some(url);
                    fmt.color = Color32::from_rgb(24, 103, 196);
                    fmt.underline = Stroke::new(1., fmt.color);
                }
            }
            _ => {}
        }
        if let Some(style) = attr(attrs, "style") {
            for (name, value) in style.split(';').filter_map(|v| v.split_once(':')) {
                let value = value
                    .trim()
                    .trim_end_matches("!important")
                    .trim()
                    .to_ascii_lowercase();
                match name.trim().to_ascii_lowercase().as_str() {
                    "color" => {
                        if let Some(c) = color(&value) {
                            fmt.color = c
                        }
                    }
                    "background-color" | "background" => {
                        if let Some(c) = color(&value) {
                            fmt.background = c
                        }
                    }
                    "display" if value == "none" => self.hidden = true,
                    "font-style" => fmt.italics = value == "italic" || value == "oblique",
                    "white-space" => self.pre = value.starts_with("pre"),
                    "font-weight" => weight(
                        fmt,
                        if value == "bold" {
                            700.
                        } else {
                            value.parse().unwrap_or(400.)
                        },
                    ),
                    "font-family" if value.contains("monospace") => {
                        fmt.font_id = FontId::monospace(fmt.font_id.size)
                    }
                    "font-size" => {
                        let size = if let Some(s) = value.strip_suffix("px") {
                            s.parse().ok()
                        } else if let Some(s) = value.strip_suffix("pt") {
                            s.parse::<f32>().ok().map(|v| v * 4. / 3.)
                        } else if let Some(s) = value.strip_suffix('%') {
                            s.parse::<f32>().ok().map(|v| v / 100. * fmt.font_id.size)
                        } else if let Some(s) = value.strip_suffix("em") {
                            s.parse::<f32>().ok().map(|v| v * fmt.font_id.size)
                        } else {
                            None
                        };
                        if let Some(size) = size.filter(|v| v.is_finite()) {
                            fmt.font_id.size = size.clamp(6., 96.);
                        }
                    }
                    "text-decoration" | "text-decoration-line" => {
                        if value.contains("underline") {
                            fmt.underline = Stroke::new(1., fmt.color);
                        }
                        if value.contains("line-through") {
                            fmt.strikethrough = Stroke::new(1., fmt.color);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "blockquote"
            | "address"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "li"
            | "tr"
            | "ol"
            | "ul"
            | "hr"
    )
}

impl Document {
    pub(super) fn parse(html: String, plain: String, ignore: bool) -> Self {
        let fragment = html
            .split_once("<!--StartFragment-->")
            .and_then(|(_, v)| v.split_once("<!--EndFragment-->"))
            .map_or(html.as_str(), |(v, _)| v);
        let mut remaining = fragment.trim_end_matches('\0');
        let mut job = LayoutJob::default();
        let mut stack = vec![("", Style::default())];
        let mut links = Vec::new();
        let mut chars = 0;
        let mut newline = false;
        while !remaining.is_empty() {
            let (text, next) = remaining.split_once('<').unwrap_or((remaining, ""));
            remaining = next;
            let style = &stack.last().unwrap().1;
            if !text.is_empty() && !style.hidden {
                let mut text = decode(text);
                if !style.pre {
                    let mut prev =
                        job.text.is_empty() || job.text.ends_with([' ', '\n']) || newline;
                    text = text
                        .chars()
                        .filter_map(|c| {
                            if c.is_ascii_whitespace() {
                                let repeat = prev;
                                prev = true;
                                (!repeat).then_some(' ')
                            } else {
                                prev = false;
                                Some(c)
                            }
                        })
                        .collect();
                }
                if !text.is_empty() {
                    if newline && !job.text.is_empty() {
                        job.append("\n", 0., style.format.clone());
                        chars += 1;
                    }
                    newline = false;
                    let end = chars + text.chars().count();
                    if let Some(url) = &style.link {
                        links.push((chars..end, url.clone()));
                    }
                    job.append(&text, 0., style.format.clone());
                    chars = end;
                }
            }
            if remaining.is_empty() {
                break;
            }
            if let Some(comment) = remaining.strip_prefix("!--") {
                remaining = comment.split_once("-->").map_or("", |(_, rest)| rest);
                continue;
            }
            let mut quote = None;
            let Some(end) = remaining.find(|c| match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                    false
                }
                None if c == '\'' || c == '"' => {
                    quote = Some(c);
                    false
                }
                None => c == '>',
            }) else {
                break;
            };
            let raw = remaining[..end].trim();
            remaining = &remaining[end + 1..];
            let closing = raw.starts_with('/');
            let raw = raw.trim_matches('/');
            let (name, attrs) = raw.split_once(char::is_whitespace).unwrap_or((raw, ""));
            let lower = name.to_ascii_lowercase();
            let tag = lower.as_str();
            if name.is_empty() || tag.starts_with('!') {
                continue;
            }
            if closing {
                if let Some(i) = stack
                    .iter()
                    .rposition(|(n, _)| n.eq_ignore_ascii_case(name))
                {
                    stack.truncate(i);
                }
                if block(tag) {
                    newline = true;
                }
                continue;
            }
            if matches!(
                tag,
                "meta" | "link" | "input" | "wbr" | "base" | "source" | "col"
            ) {
                continue;
            }
            let parent = &mut stack.last_mut().unwrap().1;
            if tag == "br" {
                if !parent.hidden {
                    job.append("\n", 0., parent.format.clone());
                    chars += 1;
                    newline = false;
                }
                continue;
            }
            if tag == "li" {
                if let Some(n) = &mut parent.ordered {
                    *n += 1;
                }
            }
            let mut style = parent.clone();
            style.apply(tag, attrs);
            if !style.hidden {
                if block(tag) {
                    newline = true;
                }
                let prefix = match tag {
                    "li" => Some(
                        style
                            .ordered
                            .map_or_else(|| "• ".into(), |n| format!("{n}. ")),
                    ),
                    "hr" => Some("────────────────".into()),
                    "img" => attr(attrs, "alt"),
                    "td" | "th" if !newline && !job.text.is_empty() => Some("    ".into()),
                    _ => None,
                };
                if let Some(text) = prefix {
                    if newline && !job.text.is_empty() {
                        job.append("\n", 0., style.format.clone());
                        chars += 1;
                    }
                    newline = false;
                    job.append(&text, 0., style.format.clone());
                    chars += text.chars().count();
                }
            }
            if !matches!(tag, "img" | "hr") && stack.len() < 65 {
                stack.push((name, style));
            }
        }
        let plain = if plain.trim().is_empty() {
            job.text.clone()
        } else {
            plain
        };
        Self {
            html,
            plain,
            ignore,
            job,
            links,
        }
    }
    pub(super) fn measure(&self, ctx: &egui::Context, width: f32) -> egui::Vec2 {
        let mut job = self.job.clone();
        job.wrap.max_width = width;
        ctx.fonts_mut(|f| f.layout_job(job)).size()
    }
    pub(super) fn show(&self, ui: &mut Ui, zoom: f32, selectable: bool, selected: bool) {
        let mut job = self.job.clone();
        for section in &mut job.sections {
            section.format.font_id.size *= zoom;
            if selected {
                section.format.background = ui.visuals().selection.bg_fill;
            }
        }
        job.wrap.max_width = ui.available_width();
        let galley = ui.painter().layout_job(job);
        let response = ui.add(
            egui::Label::new(galley.clone())
                .selectable(selectable)
                .wrap(),
        );
        if let Some(pos) = response.hover_pos() {
            let cur = galley.cursor_from_pos(pos - response.rect.min);
            if let Some((_, url)) = self
                .links
                .iter()
                .find(|(range, _)| range.contains(&cur.index.0))
            {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                response.on_hover_text(url);
                if ui.input(|i| i.pointer.primary_clicked()) {
                    let _ = crate::preferences::open(std::path::Path::new(url));
                }
            }
        }
    }
    pub(super) fn formatted(&self) -> bool {
        !self.ignore && !self.job.text.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_fragment_keeps_runs_and_link_but_omits_non_visible_markup() {
        let html="<!--StartFragment--><p>Hello <b style='color:#ff0000'>A &amp; B</b></p><script>bad</script><a href=\"https://example.org\">示例</a><!--EndFragment-->";
        let doc = Document::parse(html.into(), String::new(), false);
        assert_eq!(doc.plain, "Hello A & B\n示例");
        assert_eq!(doc.links[0].0, 12..14);
        assert_eq!(doc.job.sections[1].format.color, Color32::RED);
    }
}
