use serde_json::{Value, json};
use wordcraft_doc::{Document, Paragraph, StoryRef};

use super::{Mention, MentionKind, anchor, anchor_comment, comment_by_durable_id, excerpt, of_comment};
use crate::Session;
use crate::io::{open_bytes, save_bytes};

fn ann() -> Mention {
    Mention::user("ann lee", "Ann Lee")
}

fn bob() -> Mention {
    Mention::email("Bob@Example.org", "bob@example.org")
}

fn session() -> Session {
    let mut s = Session::new(Document::from_text("A paragraph to comment on"));
    s.run("document.setText", &json!({"text": "A paragraph to comment on"})).unwrap();
    s
}

fn new_comment(s: &mut Session, text: &str, mentions: &[Mention]) -> u32 {
    let r = s.run("review.newComment", &json!({"text": text, "mentions": mentions})).unwrap();
    r["id"].as_u64().unwrap() as u32
}

fn listed(s: &mut Session, id: u32) -> Value {
    let list = s.run("review.comments", &json!({})).unwrap();
    list.as_array().unwrap().iter().find(|c| c["id"] == json!(id)).cloned().unwrap()
}

/// The person a link names survives the trip through its text form, whatever the uid holds.
#[test]
fn a_mention_link_names_the_same_person_back() {
    for m in [ann(), bob(), Mention::user("o'neil/ä%", "O'Neil")] {
        let back = Mention::from_link(&m.link(), &m.text()).expect("read back");
        assert!(back.same(&m.clone().checked().unwrap()), "{m:?} -> {back:?}");
    }
    assert_eq!(Mention::from_link("https://example.org", "@Ann"), None, "a web link is no mention");
    assert_eq!(Mention::from_link(&ann().link(), "Ann"), None, "text without @ is no mention");
}

/// The comment keeps who it names next to its text: listed with the comment, kept through a
/// plain edit of the rest of the text, and dropped once the name is deleted.
#[test]
fn a_comment_keeps_its_mentions_through_edits() {
    let mut s = session();
    let id = new_comment(&mut s, "@Ann Lee and @bob@example.org please look", &[ann(), bob()]);
    let c = listed(&mut s, id);
    assert_eq!(c["mentions"].as_array().map(Vec::len), Some(2), "{c}");
    assert!(c["durableId"].as_str().is_some_and(|d| !d.is_empty()), "a mentioned comment can be named across saves: {c}");
    // A plain edit (the editor sends text only) keeps both.
    s.run("review.editComment", &json!({"id": id, "text": "@Ann Lee and @bob@example.org please look again"})).unwrap();
    assert_eq!(of_comment(&s.doc, id).len(), 2);
    // Deleting Bob's name un-mentions him.
    s.run("review.editComment", &json!({"id": id, "text": "@Ann Lee please look"})).unwrap();
    let left = of_comment(&s.doc, id);
    assert_eq!(left.len(), 1);
    assert!(left[0].same(&ann()));
    // A mention whose name is not in the text is not recorded.
    let other = new_comment(&mut s, "no names here", &[bob()]);
    assert!(of_comment(&s.doc, other).is_empty());
}

/// A reply records its own mentions; `@Ann` does not take the place of `@Ann Lee`.
#[test]
fn a_reply_records_its_mentions_and_longer_names_win() {
    let mut s = session();
    let root = new_comment(&mut s, "first", &[]);
    let short = Mention::user("ann", "Ann");
    let r = s.run("review.reply", &json!({"id": root, "text": "@Ann Lee, @Ann", "mentions": [short.clone(), ann()]})).unwrap();
    let reply = r["id"].as_u64().unwrap() as u32;
    let got = of_comment(&s.doc, reply);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got[0].same(&ann()) && got[1].same(&short), "each name carries its own person: {got:?}");
}

/// Write, then read: the comment still names the same people, Word and LibreOffice see
/// `@label` as text, and the comment keeps the durable id its mention anchor uses.
#[test]
fn mentions_survive_a_docx_round_trip() {
    let mut s = session();
    let id = new_comment(&mut s, "@Ann Lee and @bob@example.org please look", &[ann(), bob()]);
    let durable = listed(&mut s, id)["durableId"].as_str().unwrap().to_string();
    let bytes = save_bytes("m.docx", &s.doc).unwrap();
    let back = open_bytes("m.docx", &bytes).unwrap();
    let cid = comment_by_durable_id(&back, &durable).expect("the anchor's comment is found after a reload");
    let text = back.plain_text(StoryRef::Part(back.comments[&cid].part));
    assert!(text.contains("@Ann Lee") && text.contains("@bob@example.org"), "{text}");
    let got = of_comment(&back, cid);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().any(|m| m.same(&ann()) && m.label == "Ann Lee"));
    assert!(got.iter().any(|m| m.same(&bob()) && m.kind == MentionKind::Email));
    assert_eq!(anchor_comment(&anchor(&durable)), Some(durable.as_str()));
}

/// A `mailto:` link over `@Name` from another word processor reads as an email mention.
#[test]
fn a_mailto_link_over_an_at_name_reads_as_an_email_mention() {
    let mut s = session();
    let id = new_comment(&mut s, "@Carol Diaz see this", &[]);
    let part = s.doc.comments[&id].part;
    let mut p = Paragraph::with_text("@Carol Diaz see this", Default::default());
    p.format(0, "@Carol Diaz".len(), &|c| c.link = Some("mailto:Carol@Example.org?subject=x".into())).unwrap();
    s.doc.set_story(StoryRef::Part(part), vec![wordcraft_doc::para_block(p)]).unwrap();
    let got = of_comment(&s.doc, id);
    assert_eq!(got, vec![Mention::email("carol@example.org", "Carol Diaz")]);
}

#[test]
fn an_excerpt_is_cut_at_a_word() {
    let long = "word ".repeat(100);
    let e = excerpt(&long);
    assert!(e.chars().count() <= super::EXCERPT_CHARS && e.ends_with('…'), "{e}");
    assert!(e.trim_end_matches('…').ends_with("word"), "cut at a word: {e}");
    assert_eq!(excerpt(" short "), "short");
}
