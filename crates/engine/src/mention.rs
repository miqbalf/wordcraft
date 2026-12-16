//! Comment @mentions (MN1): who a comment names, kept in the comment's own text.
//!
//! A mention is the text `@<label>` in a comment, carrying a hyperlink that says who it is:
//! `mailto:<address>` for an email address and `nc:<uid>` for a Nextcloud user (the uid
//! percent-encoded). The link is the structured record: editing the label's letters inside the
//! link never changes who is named, and the list of a comment's mentions is read back from its
//! links ([`of_comment`]).
//!
//! Why links in the text and not a field beside it: the comment text already travels everywhere a
//! comment does. A live room shares it as the comment's story (`part/<id>`), so no new value shape
//! enters the room (the replica schema stays the same); the docx writer and reader keep
//! hyperlinks in `comments.xml`, so the file round-trips with no format of our own; and Word and
//! LibreOffice show `@label` as a link. A Word mention (a `mailto:` link over `@Name`) reads back
//! as an email mention. See `docs/comment-mentions.md`.
//!
//! The comment editor is plain text, so the commands that write a comment's text
//! (`review.newComment`, `review.reply`, `review.editComment`) put the links back over each
//! `@label` they are given ([`mark`]). A mention whose `@label` is gone from the text is dropped:
//! deleting the name un-mentions the person.

use serde::{Deserialize, Serialize};
use wordcraft_doc::{Block, Blocks, Document, Paragraph};

/// The most mentions one comment keeps.
pub const MAX_PER_COMMENT: usize = 50;
/// The longest id (a uid or an address), in bytes.
pub const MAX_ID_BYTES: usize = 254;
/// The longest label, in characters.
pub const MAX_LABEL_CHARS: usize = 128;
/// The longest excerpt sent with a mention, in characters (the page's limit).
pub const EXCERPT_CHARS: usize = 300;

const USER_SCHEME: &str = "nc:";
const MAIL_SCHEME: &str = "mailto:";

/// Who a mention names: a Nextcloud account or an email address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MentionKind {
    User,
    Email,
}

/// One mention, as the page's contract has it: `{kind, id, label}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mention {
    pub kind: MentionKind,
    /// The Nextcloud uid, or the address in lower case.
    pub id: String,
    /// What the text shows after the `@`.
    pub label: String,
}

impl Mention {
    pub fn user(uid: &str, label: &str) -> Mention {
        Mention { kind: MentionKind::User, id: uid.to_string(), label: label.to_string() }
    }

    pub fn email(address: &str, label: &str) -> Mention {
        Mention { kind: MentionKind::Email, id: address.to_ascii_lowercase(), label: label.to_string() }
    }

    /// The mention when it is usable: an id within [`MAX_ID_BYTES`] without control characters
    /// or spaces at its ends (an address with an `@`, in lower case), and a one-line label within
    /// [`MAX_LABEL_CHARS`]. A blank label is the id.
    pub fn checked(mut self) -> Option<Mention> {
        if self.id.is_empty() || self.id.len() > MAX_ID_BYTES || self.id.chars().any(char::is_control) || self.id.trim() != self.id {
            return None;
        }
        if self.kind == MentionKind::Email {
            if !self.id.contains('@') || self.id.contains(char::is_whitespace) {
                return None;
            }
            self.id = self.id.to_ascii_lowercase();
        }
        let label = self.label.trim();
        let label = if label.is_empty() { self.id.as_str() } else { label };
        if label.chars().any(char::is_control) || label.chars().count() > MAX_LABEL_CHARS {
            return None;
        }
        self.label = label.to_string();
        Some(self)
    }

    /// The text the comment shows: `@label`.
    pub fn text(&self) -> String {
        format!("@{}", self.label)
    }

    /// The hyperlink that records who it is.
    pub fn link(&self) -> String {
        match self.kind {
            MentionKind::User => format!("{USER_SCHEME}{}", encode(&self.id)),
            MentionKind::Email => format!("{MAIL_SCHEME}{}", encode(&self.id)),
        }
    }

    /// The mention a link over `text` records: `text` starts with `@`, and the link is a
    /// `nc:` or `mailto:` one (a query after `?` in a `mailto:` is ignored).
    pub fn from_link(link: &str, text: &str) -> Option<Mention> {
        let label = text.strip_prefix('@')?.trim();
        let scheme = |s: &str| link.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s));
        let m = if scheme(USER_SCHEME) {
            Mention::user(&decode(&link[USER_SCHEME.len()..])?, label)
        } else if scheme(MAIL_SCHEME) {
            let rest = &link[MAIL_SCHEME.len()..];
            Mention::email(&decode(rest.split('?').next().unwrap_or(rest))?, label)
        } else {
            return None;
        };
        m.checked()
    }

    /// Whether two mentions name the same person.
    pub fn same(&self, other: &Mention) -> bool {
        self.kind == other.kind && self.id == other.id
    }
}

/// Percent-encodes everything but letters, digits and `-._~@+`.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'@' | b'+') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The inverse of [`encode`] (any `%XX`); `None` for a broken escape or bytes that are not UTF-8.
fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The mentions recorded in `blocks`' paragraphs, in reading order, each person once.
pub fn in_blocks(blocks: &Blocks) -> Vec<Mention> {
    let mut out: Vec<Mention> = Vec::new();
    for b in blocks {
        let Block::Para(p) = b.as_ref() else { continue };
        for m in in_paragraph(p) {
            if !out.iter().any(|o| o.same(&m)) && out.len() < MAX_PER_COMMENT {
                out.push(m);
            }
        }
    }
    out
}

fn in_paragraph(p: &Paragraph) -> Vec<Mention> {
    let mut out = Vec::new();
    // Neighbouring runs with one link are one hyperlink.
    let mut open: Option<(String, usize, usize)> = None;
    let close = |open: &mut Option<(String, usize, usize)>, out: &mut Vec<Mention>| {
        if let Some((link, a, b)) = open.take()
            && let Some(m) = p.text.get(a..b).and_then(|t| Mention::from_link(&link, t))
        {
            out.push(m);
        }
    };
    for (range, props) in p.run_ranges() {
        let link = props.link.as_deref();
        if let (Some((o, _, end)), Some(l)) = (&mut open, link)
            && o.as_str() == l
            && *end == range.start
        {
            *end = range.end;
            continue;
        }
        close(&mut open, &mut out);
        if let Some(l) = link {
            open = Some((l.to_string(), range.start, range.end));
        }
    }
    close(&mut open, &mut out);
    out
}

/// The mentions of comment `id` (none for a comment that does not exist).
pub fn of_comment(doc: &Document, id: u32) -> Vec<Mention> {
    doc.comments.get(&id).and_then(|c| doc.parts.get(&c.part)).map(|part| in_blocks(&part.blocks)).unwrap_or_default()
}

/// Puts each mention's link over the first `@label` in `paras` that has no link yet and ends at
/// a word boundary; returns the mentions that found their text, each person once. The rest are
/// dropped: their name is no longer in the comment.
pub fn mark(paras: &mut [Paragraph], mentions: &[Mention]) -> Vec<Mention> {
    let mut placed: Vec<Mention> = Vec::new();
    // Longer labels first, so `@Ann Lee` is not taken by `@Ann`.
    let mut order: Vec<&Mention> = mentions.iter().collect();
    order.sort_by_key(|m| std::cmp::Reverse(m.label.len()));
    for m in order {
        if placed.iter().any(|p| p.same(m)) || placed.len() >= MAX_PER_COMMENT {
            continue;
        }
        let Some(m) = m.clone().checked() else { continue };
        let needle = m.text();
        let link = m.link();
        'paras: for p in paras.iter_mut() {
            let mut from = 0;
            while let Some(found) = p.text.get(from..).and_then(|t| t.find(&needle)) {
                let (a, b) = (from + found, from + found + needle.len());
                from = a + 1;
                let boundary = p.text[b..].chars().next().is_none_or(|c| !c.is_alphanumeric());
                let free = p.run_ranges().all(|(r, props)| r.end <= a || r.start >= b || props.link.is_none());
                if boundary && free && p.format(a, b, &|props| props.link = Some(link.clone())).is_ok() {
                    placed.push(m.clone());
                    break 'paras;
                }
            }
        }
    }
    // Back in reading order.
    let at = |m: &Mention| paras.iter().enumerate().find_map(|(i, p)| p.text.find(&m.text()).map(|o| (i, o))).unwrap_or((usize::MAX, 0));
    placed.sort_by_key(at);
    placed
}

/// Comment text cut for a notification: at most [`EXCERPT_CHARS`] characters, at a word, with
/// "…" when cut.
pub fn excerpt(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= EXCERPT_CHARS {
        return text.to_string();
    }
    let cut: String = text.chars().take(EXCERPT_CHARS - 1).collect();
    let at_word = match cut.rfind(char::is_whitespace) {
        Some(i) if i > cut.len() / 2 => &cut[..i],
        _ => cut.as_str(),
    };
    format!("{}…", at_word.trim_end())
}

/// Gives comment `id` a durable id when it has none, so a mention can name it across saves and
/// reloads (`w16cid:durableId`, which the docx writer keeps). Returns it.
pub fn ensure_durable_id(doc: &mut Document, id: u32) -> Option<String> {
    let c = doc.comments.get(&id)?;
    if let Some(d) = c.durable_id.as_deref().filter(|d| durable_ok(d)) {
        return Some(d.to_ascii_uppercase());
    }
    let used: std::collections::HashSet<String> =
        doc.comments.values().filter_map(|c| c.durable_id.as_deref()).map(str::to_ascii_uppercase).collect();
    // Seeded from the comment itself, so it differs between comments and documents; the
    // writer's own ids start at 0x10000001, these at 0x20000000.
    let mut h: u32 = 0x811C_9DC5;
    for b in c.author.bytes().chain(c.date.bytes()).chain(id.to_le_bytes()).chain(c.part.to_le_bytes()) {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    let mut v = 0x2000_0000 + h % 0x5000_0000;
    let d = loop {
        let d = format!("{v:08X}");
        if !used.contains(&d) {
            break d;
        }
        v = if v + 1 >= 0x7FFF_FFFF { 0x2000_0000 } else { v + 1 };
    };
    doc.comments.get_mut(&id)?.durable_id = Some(d.clone());
    Some(d)
}

/// The comment whose durable id is `durable` (any case).
pub fn comment_by_durable_id(doc: &Document, durable: &str) -> Option<u32> {
    doc.comments.iter().find(|(_, c)| c.durable_id.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(durable))).map(|(id, _)| *id)
}

fn durable_ok(d: &str) -> bool {
    d.len() <= 8 && u32::from_str_radix(d, 16).is_ok_and(|v| v != 0 && v < 0x7FFF_FFFF)
}

/// The anchor a mention sends for comment `durable`: `c:<durable id>`.
pub fn anchor(durable: &str) -> String {
    format!("c:{durable}")
}

/// The durable id an anchor from [`anchor`] names.
pub fn anchor_comment(anchor: &str) -> Option<&str> {
    anchor.strip_prefix("c:").filter(|d| durable_ok(d))
}

#[cfg(test)]
mod tests;
