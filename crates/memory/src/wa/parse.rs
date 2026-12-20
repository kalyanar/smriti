//! The `_chat.txt` grammar: one header per message (date, time, then a sender and text), continuation
//! lines for multi-line messages, system lines, media and the deleted and edited markers. Pure: text in,
//! messages out, never a guess about the date order (an undecidable file comes back as a [`Question`]).
use crate::time::{DAY_MS, MINUTE_MS, days_from_civil, days_in_month};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

/// Which app wrote the export. iOS: `[31/12/23, 9:41:05 PM] Name: text`; Android: `31/12/2023, 21:41 - Name: text`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Ios,
    Android,
}
impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Ios => "ios",
            Family::Android => "android",
        }
    }
}

/// How the three date fields are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateOrder {
    /// 31/12/23
    Dmy,
    /// 12/31/23
    Mdy,
    /// 2023/12/31 (a four-digit first field)
    Ymd,
}
impl DateOrder {
    pub fn name(self) -> &'static str {
        match self {
            DateOrder::Dmy => "dmy",
            DateOrder::Mdy => "mdy",
            DateOrder::Ymd => "ymd",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "dmy" => DateOrder::Dmy,
            "mdy" => DateOrder::Mdy,
            "ymd" => DateOrder::Ymd,
            _ => return None,
        })
    }
}

/// Why the order is what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// The host passed it (the parent answered the question).
    Given,
    /// Some date's first field is above 12.
    FirstOver12,
    /// Some date's second field is above 12.
    SecondOver12,
    /// The first field has four digits.
    YearFirst,
    /// Only one reading keeps the dates in order.
    Monotone,
}
impl Evidence {
    pub fn name(self) -> &'static str {
        match self {
            Evidence::Given => "given",
            Evidence::FirstOver12 => "first-field-over-12",
            Evidence::SecondOver12 => "second-field-over-12",
            Evidence::YearFirst => "year-first",
            Evidence::Monotone => "monotone",
        }
    }
}

/// What the host tells the parser.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// The parent's answer to a [`Question`]; overrides the evidence.
    pub order: Option<DateOrder>,
    /// The device locale's order, offered as the default answer when the file cannot decide. Never applied
    /// on its own.
    pub locale_hint: Option<DateOrder>,
}

/// The file cannot say whether 03/04 is 3 April or 4 March: the parent has to.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// "Is 03/04/24 3 April 2024 or 4 March 2024?"
    pub text: String,
    /// A date as the file wrote it, read both ways: (as written, read d/m, read m/d).
    pub example: (String, String, String),
    pub hint: Option<DateOrder>,
    /// True when the file holds evidence for both orders (a day above 12 in each position).
    pub contradictory: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Sticker,
    Gif,
    Document,
    Contact,
    /// `<Media omitted>`: Android does not say which.
    Unknown,
}
impl MediaKind {
    pub fn name(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
            MediaKind::Audio => "audio",
            MediaKind::Sticker => "sticker",
            MediaKind::Gif => "gif",
            MediaKind::Document => "document",
            MediaKind::Contact => "contact",
            MediaKind::Unknown => "unknown",
        }
    }
    /// From an attached file's name: WhatsApp's own names (`00000002-PHOTO-…`, `IMG-…-WA0003`, `PTT-…`)
    /// first, then the extension.
    pub fn of_file(name: &str) -> MediaKind {
        let upper = name.to_ascii_uppercase();
        let ext = upper.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        let has = |s: &str| upper.contains(s);
        if has("-STICKER-") || upper.starts_with("STK-") {
            MediaKind::Sticker
        } else if has("-GIF-") || ext == "GIF" {
            MediaKind::Gif
        } else if has("-PHOTO-") || upper.starts_with("IMG-") {
            MediaKind::Image
        } else if has("-VIDEO-") || upper.starts_with("VID-") {
            MediaKind::Video
        } else if has("-AUDIO-") || upper.starts_with("PTT-") || upper.starts_with("AUD-") {
            MediaKind::Audio
        } else {
            match ext {
                "JPG" | "JPEG" | "PNG" | "HEIC" => MediaKind::Image,
                "WEBP" => MediaKind::Sticker,
                "MP4" | "MOV" | "3GP" => MediaKind::Video,
                "OPUS" | "M4A" | "MP3" | "OGG" | "AAC" | "WAV" => MediaKind::Audio,
                "VCF" => MediaKind::Contact,
                _ => MediaKind::Document,
            }
        }
    }
}

/// A media reference in a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub kind: MediaKind,
    /// The attached file's name in the export; `None` when the export left the media out.
    pub file: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsgKind {
    Text,
    Media,
    Deleted,
    /// Encryption notice, joined, left, added, changed number or subject, missed calls: no sender.
    System,
}
impl MsgKind {
    pub fn name(self) -> &'static str {
        match self {
            MsgKind::Text => "text",
            MsgKind::Media => "media",
            MsgKind::Deleted => "deleted",
            MsgKind::System => "system",
        }
    }
}

/// One message as the export showed it.
#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    /// 1-based line of its header in the file.
    pub line: u32,
    /// Local wall-clock milliseconds since 1970-01-01 (no zone: the export has none).
    pub local_ms: i64,
    /// Whether the header carried seconds.
    pub seconds: bool,
    /// The contact name or number as saved on the exporting phone; `None` for a system line.
    pub sender: Option<String>,
    /// What precedes a system line's text, when it had one (iOS writes the group's name there).
    pub label: Option<String>,
    pub kind: MsgKind,
    /// The text as written, without the export's direction marks and without the edited marker. A media
    /// message's text is its caption (often empty); a deleted one's is the marker as shown.
    pub text: String,
    pub media: Option<Media>,
    /// The export marked it `<This message was edited>`.
    pub edited: bool,
}

/// One parsed export.
#[derive(Clone, Debug, PartialEq)]
pub struct Export {
    /// SHA-256 of the file's bytes as given: the export's id.
    pub digest: [u8; 32],
    pub family: Family,
    pub order: DateOrder,
    pub evidence: Evidence,
    /// The clock was 12-hour.
    pub h12: bool,
    pub messages: Vec<Msg>,
    /// Lines before the first header (not part of any message).
    pub preamble_lines: u32,
    /// Lines that looked like a header but were read as text (another format, an impossible date).
    pub header_like_continuations: u32,
}

/// What [`parse`] returns.
#[derive(Clone, Debug, PartialEq)]
pub enum Parsed {
    Ready(Export),
    /// The date order cannot be decided from the file: ask the parent, then parse again with
    /// [`Options::order`].
    Ask(Question),
}

/// Why a file is not an export at all.
#[derive(Clone, Debug, PartialEq)]
pub enum ParseError {
    NoMessages,
}

// ---- characters ----------------------------------------------------------------------------------

/// Direction and format marks WhatsApp writes into exports (U+200E before media and system text, at line
/// starts) and a BOM. They are not part of what anyone typed.
pub fn ignorable(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}
/// Spaces in headers: U+202F before AM/PM (iOS 17, newer Android), no-break and thin spaces.
fn space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\u{202f}' | '\u{a0}' | '\u{2009}' | '\u{2007}'
    )
}
fn strip_ignorable(s: &str) -> String {
    s.chars().filter(|c| !ignorable(*c)).collect()
}

/// A cursor over a line that skips the ignorable marks.
struct Cur<'a> {
    s: &'a str,
    i: usize,
}
impl<'a> Cur<'a> {
    fn skip(&mut self) {
        while let Some(c) = self.s[self.i..].chars().next() {
            if ignorable(c) {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }
    fn peek(&mut self) -> Option<char> {
        self.skip();
        self.s[self.i..].chars().next()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        Some(c)
    }
    fn eat(&mut self, want: char) -> bool {
        if self.peek() == Some(want) {
            self.i += want.len_utf8();
            true
        } else {
            false
        }
    }
    fn spaces(&mut self) -> usize {
        let mut n = 0;
        while self.peek().is_some_and(space) {
            self.bump();
            n += 1;
        }
        n
    }
    /// 1 to `max` ASCII digits: (value, how many).
    fn number(&mut self, max: usize) -> Option<(u32, usize)> {
        let mut v = 0u32;
        let mut n = 0;
        while n < max {
            match self.peek() {
                Some(c) if c.is_ascii_digit() => {
                    v = v * 10 + (c as u32 - '0' as u32);
                    self.bump();
                    n += 1;
                }
                _ => break,
            }
        }
        if n == 0 || self.peek().is_some_and(|c| c.is_ascii_digit()) {
            return None;
        }
        Some((v, n))
    }
    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }
}

// ---- headers -------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header<'a> {
    family: Family,
    fields: [u32; 3],
    first_len: usize,
    third_len: usize,
    sep: char,
    hour: u32,
    minute: u32,
    second: Option<u32>,
    /// `Some(pm)` on a 12-hour clock.
    pm: Option<bool>,
    rest: &'a str,
}

fn date(c: &mut Cur) -> Option<([u32; 3], usize, usize, char)> {
    let (a, la) = c.number(4)?;
    let sep = c.bump()?;
    if !matches!(sep, '/' | '.' | '-') {
        return None;
    }
    let (b, lb) = c.number(4)?;
    if !c.eat(sep) {
        return None;
    }
    let (y, ly) = c.number(4)?;
    // Year first: 2023/12/31. Otherwise a 1-2 digit day and month and a 2 or 4 digit year.
    let ok = lb <= 2
        && if la == 4 {
            ly <= 2
        } else {
            la <= 2 && (ly == 2 || ly == 4)
        };
    if !ok {
        return None;
    }
    // Some locales end the date with a dot ("31.12.23.").
    if sep == '.' {
        c.eat('.');
    }
    Some(([a, b, y], la, ly, sep))
}

/// AM/PM and the localised forms `a.m.`, `a. m.`, `p.m.` in any case.
fn ampm(c: &mut Cur) -> Option<bool> {
    let save = c.i;
    let pm = match c.bump().map(|c| c.to_ascii_lowercase()) {
        Some('a') => false,
        Some('p') => true,
        _ => {
            c.i = save;
            return None;
        }
    };
    c.eat('.');
    c.spaces();
    if c.bump().map(|c| c.to_ascii_lowercase()) != Some('m') {
        c.i = save;
        return None;
    }
    c.eat('.');
    Some(pm)
}

fn clock(c: &mut Cur) -> Option<(u32, u32, Option<u32>, Option<bool>)> {
    let (h, _) = c.number(2)?;
    let tsep = c.bump()?;
    if !matches!(tsep, ':' | '.') {
        return None;
    }
    let (m, lm) = c.number(2)?;
    if lm != 2 {
        return None;
    }
    let save = c.i;
    let s = if c.eat(tsep) {
        match c.number(2) {
            Some((s, 2)) => Some(s),
            _ => {
                c.i = save;
                None
            }
        }
    } else {
        None
    };
    let save = c.i;
    let spaced = c.spaces() > 0;
    let pm = if spaced { ampm(c) } else { None };
    if pm.is_none() {
        c.i = save;
    }
    Some((h, m, s, pm))
}

fn header(line: &str) -> Option<Header<'_>> {
    let mut c = Cur { s: line, i: 0 };
    let family = if c.eat('[') {
        Family::Ios
    } else {
        Family::Android
    };
    let (fields, first_len, third_len, sep) = date(&mut c)?;
    c.eat(',');
    if c.spaces() == 0 {
        return None;
    }
    let (hour, minute, second, pm) = clock(&mut c)?;
    match family {
        Family::Ios => {
            if !c.eat(']') {
                return None;
            }
            c.spaces();
        }
        Family::Android => {
            c.spaces();
            if !(c.eat('-') || c.eat('\u{2013}')) {
                return None;
            }
            if c.spaces() == 0 && c.peek().is_some() {
                return None;
            }
        }
    }
    Some(Header {
        family,
        fields,
        first_len,
        third_len,
        sep,
        hour,
        minute,
        second,
        pm,
        rest: c.rest(),
    })
}

fn year_of(v: u32, len: usize) -> i64 {
    if len <= 2 { 2000 + v as i64 } else { v as i64 }
}

/// The local wall-clock milliseconds of a header under an order, if the date and time exist.
fn local_ms(h: &Header, order: DateOrder) -> Option<i64> {
    let [a, b, c] = h.fields;
    let (y, m, d) = match order {
        DateOrder::Ymd => (a as i64, b, c),
        DateOrder::Dmy => (year_of(c, h.third_len), b, a),
        DateOrder::Mdy => (year_of(c, h.third_len), a, b),
    };
    if order == DateOrder::Ymd && h.first_len != 4 || order != DateOrder::Ymd && h.first_len == 4 {
        return None;
    }
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) || !(1970..=2200).contains(&y) {
        return None;
    }
    let hour = match h.pm {
        Some(pm) => {
            if !(1..=12).contains(&h.hour) {
                return None;
            }
            (h.hour % 12) + if pm { 12 } else { 0 }
        }
        None => h.hour,
    };
    if hour > 23 || h.minute > 59 || h.second.is_some_and(|s| s > 59) {
        return None;
    }
    let secs = hour as i64 * 3600 + h.minute as i64 * 60 + h.second.unwrap_or(0) as i64;
    Some(days_from_civil(y, m, d) * DAY_MS + secs * 1000)
}

// ---- message bodies ------------------------------------------------------------------------------

const SYSTEM: [&str; 30] = [
    "messages and calls are end-to-end encrypted",
    "messages to this group are now secured",
    "created group",
    "created this group",
    "joined using this group's invite link",
    "joined using this group",
    "changed the subject",
    "changed this group's icon",
    "deleted this group's icon",
    "changed the group description",
    "changed the group name",
    "changed their phone number",
    "changed to +",
    "security code changed",
    "your security code with",
    "you're now an admin",
    "now an admin",
    "no longer an admin",
    "missed voice call",
    "missed video call",
    "missed group voice call",
    "missed group video call",
    "turned on disappearing messages",
    "turned off disappearing messages",
    "this chat is with a business account",
    "pinned a message",
    "changed the settings",
    "added",
    "removed",
    "left",
];
/// A system phrase anywhere, the short verbs only as whole words.
fn system_text(text: &str) -> bool {
    let t = text.to_lowercase();
    SYSTEM.iter().any(|p| {
        if matches!(*p, "added" | "removed" | "left") {
            t.split(|c: char| !c.is_alphanumeric()).any(|w| w == *p)
        } else {
            t.contains(p)
        }
    })
}
/// What can stand before ": " as a sender. A system line with a colon in it ("changed the subject from
/// "a" to "b: c"") puts a sentence there.
fn plausible_sender(s: &str) -> bool {
    let n = s.chars().count();
    n > 0
        && n <= 80
        && !s.contains('"')
        && !s.contains('\u{201c}')
        && !system_text(s)
        && !s.starts_with(char::is_whitespace)
}

const DELETED: [&str; 4] = [
    "this message was deleted",
    "you deleted this message",
    "this message was deleted.",
    "you deleted this message.",
];
const EDITED: &str = "<This message was edited>";
const OMITTED: [&str; 8] = [
    "image omitted",
    "video omitted",
    "audio omitted",
    "sticker omitted",
    "gif omitted",
    "document omitted",
    "contact card omitted",
    "<media omitted>",
];

/// Reads a message's text (header removed, marks still in) into kind, text, media and edited.
fn body(raw: &str, ios_marked: bool) -> (MsgKind, String, Option<Media>, bool) {
    let mut text = strip_ignorable(raw);
    let mut edited = false;
    {
        let t = text.trim_end();
        if let Some(before) = t.strip_suffix(EDITED) {
            edited = true;
            text = before.trim_end().to_string();
        }
    }
    let (first, tail) = match text.split_once('\n') {
        Some((f, t)) => (f.to_string(), Some(t.to_string())),
        None => (text.clone(), None),
    };
    let first_t = first.trim();
    let caption = |rest: &str| -> String {
        let rest = rest.trim();
        match (&tail, rest.is_empty()) {
            (Some(t), true) => t.clone(),
            (Some(t), false) => format!("{rest}\n{t}"),
            (None, _) => rest.to_string(),
        }
    };
    // iOS: <attached: 00000012-PHOTO-2023-12-31-21-41-05.jpg>
    if let Some(inner) = first_t.strip_prefix("<attached:")
        && let Some((name, rest)) = inner.split_once('>')
        && !name.trim().is_empty()
    {
        let name = name.trim();
        let media = Media {
            kind: MediaKind::of_file(name),
            file: Some(name.to_string()),
        };
        return (MsgKind::Media, caption(rest), Some(media), edited);
    }
    // Android: IMG-20231231-WA0003.jpg (file attached)
    if let Some(name) = first_t.strip_suffix("(file attached)") {
        let name = name.trim();
        if !name.is_empty() {
            let media = Media {
                kind: MediaKind::of_file(name),
                file: Some(name.to_string()),
            };
            return (MsgKind::Media, caption(""), Some(media), edited);
        }
    }
    let lower = first_t.to_lowercase();
    if let Some(p) = OMITTED
        .iter()
        .find(|p| lower == **p || lower.ends_with(&format!(" {p}")))
    {
        let kind = match *p {
            "image omitted" => MediaKind::Image,
            "video omitted" => MediaKind::Video,
            "audio omitted" => MediaKind::Audio,
            "sticker omitted" => MediaKind::Sticker,
            "gif omitted" => MediaKind::Gif,
            "document omitted" => MediaKind::Document,
            "contact card omitted" => MediaKind::Contact,
            _ => MediaKind::Unknown,
        };
        return (
            MsgKind::Media,
            caption(""),
            Some(Media { kind, file: None }),
            edited,
        );
    }
    if tail.is_none() && DELETED.contains(&lower.as_str()) {
        return (MsgKind::Deleted, text, None, edited);
    }
    if ios_marked && tail.is_none() && system_text(first_t) {
        return (MsgKind::System, text, None, edited);
    }
    (MsgKind::Text, text, None, edited)
}

// ---- the file ------------------------------------------------------------------------------------

struct Draft<'a> {
    line: u32,
    head: Header<'a>,
    raw: String,
}

/// Parses one `_chat.txt`. Lines are split on `\n` (a trailing `\r` is dropped). The format is locked to the
/// file's majority (family, date separator, 12- or 24-hour clock), so a pasted header of another format
/// stays text inside its message.
pub fn parse(text: &str, opts: Options) -> Result<Parsed, ParseError> {
    let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let heads: Vec<Option<Header>> = lines.iter().map(|l| header(l)).collect();
    // The file's format: the most common (family, separator, 12h) among header-shaped lines.
    let mut tally: Vec<((Family, char, bool), u32)> = Vec::new();
    for h in heads.iter().flatten() {
        let k = (h.family, h.sep, h.pm.is_some());
        match tally.iter_mut().find(|(t, _)| *t == k) {
            Some((_, n)) => *n += 1,
            None => tally.push((k, 1)),
        }
    }
    let Some(&((family, sep, h12), _)) = tally.iter().max_by_key(|(_, n)| *n) else {
        return Err(ParseError::NoMessages);
    };
    let fits = |h: &Header| h.family == family && h.sep == sep && h.pm.is_some() == h12;

    // The date order.
    let candidates: Vec<&Header> = heads.iter().flatten().filter(|h| fits(h)).collect();
    let (order, evidence) = match opts.order {
        Some(o) => (o, Evidence::Given),
        None => match decide(&candidates) {
            Ok(v) => v,
            Err(contradictory) => {
                return Ok(Parsed::Ask(question(
                    &candidates,
                    opts.locale_hint,
                    contradictory,
                )));
            }
        },
    };

    let mut messages = Vec::new();
    let mut preamble = 0u32;
    let mut header_like = 0u32;
    let mut draft: Option<Draft> = None;
    for (at, line) in lines.iter().enumerate() {
        let accepted = heads[at]
            .filter(|h| fits(h))
            .and_then(|h| local_ms(&h, order).map(|ms| (h, ms)));
        if heads[at].is_some() && accepted.is_none() {
            header_like += 1;
        }
        match accepted {
            Some((head, _)) => {
                if let Some(d) = draft.take() {
                    messages.push(finish(d, order));
                }
                draft = Some(Draft {
                    line: at as u32 + 1,
                    head,
                    raw: head.rest.to_string(),
                });
            }
            None => match &mut draft {
                Some(d) => {
                    d.raw.push('\n');
                    d.raw.push_str(line);
                }
                None => {
                    if !line.trim().is_empty() {
                        preamble += 1;
                    }
                }
            },
        }
    }
    if let Some(d) = draft.take() {
        messages.push(finish(d, order));
    }
    // A file's trailing newline leaves an empty last continuation: drop trailing empty lines of the last
    // message only when the file ended with a newline.
    if text.ends_with('\n')
        && let Some(last) = messages.last_mut()
    {
        while last.text.ends_with('\n') {
            last.text.pop();
        }
    }
    if messages.is_empty() {
        return Err(ParseError::NoMessages);
    }
    Ok(Parsed::Ready(Export {
        digest,
        family,
        order,
        evidence,
        h12,
        messages,
        preamble_lines: preamble,
        header_like_continuations: header_like,
    }))
}

fn finish(d: Draft, order: DateOrder) -> Msg {
    let local = local_ms(&d.head, order).unwrap_or(0);
    let raw = d.raw.as_str();
    // Sender: the first line's text before its first ": " (or before a ":" ending it), when it can be a name.
    let first_end = raw.find('\n').unwrap_or(raw.len());
    let first = &raw[..first_end];
    let split = match first.find(": ") {
        Some(at) => Some((&raw[..at], &raw[at + 2..])),
        None => first
            .strip_suffix(':')
            .map(|s| (s, raw.get(first_end + 1..).unwrap_or(""))),
    };
    let (sender, rest) = match split {
        Some((s, rest)) => {
            let name = strip_ignorable(s).trim().to_string();
            if plausible_sender(&name) {
                (Some(name), rest)
            } else {
                (None, raw)
            }
        }
        None => (None, raw),
    };
    let base = Msg {
        line: d.line,
        local_ms: local,
        seconds: d.head.second.is_some(),
        sender: None,
        label: None,
        kind: MsgKind::System,
        text: String::new(),
        media: None,
        edited: false,
    };
    match sender {
        None => Msg {
            text: strip_ignorable(raw).trim().to_string(),
            ..base
        },
        Some(name) => {
            let ios_marked = rest.starts_with('\u{200e}');
            let (kind, text, media, edited) = body(rest, ios_marked);
            if kind == MsgKind::System {
                Msg {
                    label: Some(name),
                    text: text.trim().to_string(),
                    ..base
                }
            } else {
                Msg {
                    sender: Some(name),
                    kind,
                    text,
                    media,
                    edited,
                    ..base
                }
            }
        }
    }
}

/// Decides the order from the file alone, or says it cannot (`Err(contradictory)`).
fn decide(heads: &[&Header]) -> Result<(DateOrder, Evidence), bool> {
    if heads.is_empty() {
        return Err(false);
    }
    let year_first = heads.iter().filter(|h| h.first_len == 4).count();
    if year_first * 2 > heads.len() {
        return Ok((DateOrder::Ymd, Evidence::YearFirst));
    }
    let first = heads
        .iter()
        .filter(|h| h.first_len != 4 && h.fields[0] > 12)
        .count();
    let second = heads
        .iter()
        .filter(|h| h.first_len != 4 && h.fields[1] > 12)
        .count();
    // A stray minority (a pasted header) does not outvote the file; a real split is asked.
    if first > 0 && second * 20 <= first {
        return Ok((DateOrder::Dmy, Evidence::FirstOver12));
    }
    if second > 0 && first * 20 <= second {
        return Ok((DateOrder::Mdy, Evidence::SecondOver12));
    }
    if first > 0 && second > 0 {
        return Err(true);
    }
    // Every field is 12 or less: which reading keeps the file in order?
    let in_order = |order| {
        let mut last: Option<i64> = None;
        for h in heads {
            let Some(ms) = local_ms(h, order) else {
                return false;
            };
            if let Some(prev) = last {
                // Exports are in order to the minute; allow a few minutes of clock skew.
                if ms + 10 * MINUTE_MS < prev {
                    return false;
                }
            }
            last = Some(ms);
        }
        true
    };
    match (in_order(DateOrder::Dmy), in_order(DateOrder::Mdy)) {
        (true, false) => Ok((DateOrder::Dmy, Evidence::Monotone)),
        (false, true) => Ok((DateOrder::Mdy, Evidence::Monotone)),
        _ => Err(false),
    }
}

fn question(heads: &[&Header], hint: Option<DateOrder>, contradictory: bool) -> Question {
    // An example where the two readings differ.
    let ex = heads
        .iter()
        .find(|h| {
            h.first_len != 4 && h.fields[0] != h.fields[1] && h.fields[0] <= 12 && h.fields[1] <= 12
        })
        .or_else(|| heads.first())
        .copied();
    let (written, dmy, mdy) = match ex {
        Some(h) => {
            let [a, b, c] = h.fields;
            let y = year_of(c, h.third_len);
            let name = |m: u32| -> String {
                crate::time::MONTHS
                    .get((m as usize).wrapping_sub(1))
                    .map(|s| {
                        let mut s = s.to_string();
                        if let Some(f) = s.get_mut(0..1) {
                            f.make_ascii_uppercase();
                        }
                        s
                    })
                    .unwrap_or_else(|| format!("month {m}"))
            };
            (
                format!("{a:02}{sep}{b:02}{sep}{c:02}", sep = h.sep),
                format!("{a} {} {y}", name(b)),
                format!("{b} {} {y}", name(a)),
            )
        }
        None => (String::new(), String::new(), String::new()),
    };
    let text = if contradictory {
        format!(
            "This export has dates that only fit day/month and others that only fit month/day. Is {written} {dmy} or {mdy}?"
        )
    } else {
        format!("Is {written} {dmy} or {mdy}?")
    };
    Question {
        text,
        example: (written, dmy, mdy),
        hint,
        contradictory,
    }
}

/// The text a dedupe key hashes: kind, then the text with whitespace runs made one space and the export's
/// marks dropped. Media is one kind whatever the format said (iOS names the file, Android may say only
/// `<Media omitted>`), so the same photo from two phones keys the same; its caption is the text.
pub fn normalised(m: &Msg) -> String {
    let mut out = String::from(match m.kind {
        MsgKind::Text => "t\u{0}",
        MsgKind::Media => "m\u{0}",
        MsgKind::Deleted => "d\u{0}",
        MsgKind::System => "s\u{0}",
    });
    if m.kind != MsgKind::Deleted {
        let mut first = true;
        for w in m.text.split(|c: char| c.is_whitespace() || ignorable(c)) {
            if w.is_empty() {
                continue;
            }
            if !first {
                out.push(' ');
            }
            out.push_str(w);
            first = false;
        }
    }
    out
}
