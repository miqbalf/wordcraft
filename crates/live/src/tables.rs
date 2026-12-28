//! Tables two editors change at once.
//!
//! A table is one opaque block ([`crate::map`]): every edit in it writes the whole table, and of
//! two writes made at the same time the shared document keeps one, always the same editor's. The
//! other editor's typing was lost, in any cell of that table, for as long as both typed.
//!
//! So each write also says which edits it holds ([`SEEN`]: client space to the count of that
//! client's edits to this table). An editor that finds its own latest edits missing from the value
//! that won makes them again on it, cell by cell and char by char ([`merge_block`]), and writes the
//! result. Each editor puts back only its own edits, never another's it has seen: every edit is
//! made once, whoever won, and the editors stop once each finds its own. The shared document
//! stays one opaque block, so builds without this read it as before (and their writes win or
//! lose as before).

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use craft_collab::{Attributes, LiveDoc, SeedBlock};
use serde_json::Value;
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{Block, Blocks, Cell, CharProps, InlineObject, Paragraph, Row, Run, Table};

use crate::{LiveMap, diff, map};

/// The attribute beside [`map::OPAQUE`]: `{"<client space>": <its writes to this table>}`.
pub(crate) const SEEN: &str = "tv";

/// Which edits a value holds: client space to its count.
type Seen = BTreeMap<u32, u64>;

/// Edits of one table this editor can make again; past it the oldest go.
const KEPT: usize = 512;

/// This editor's edits of one table.
#[derive(Clone, Debug, Default)]
pub(crate) struct OwnEdits {
    /// How many so far. Never counted back, so a number names one edit.
    count: u64,
    /// Its number, and the table before and after it, oldest first.
    kept: VecDeque<(u64, Arc<Block>, Arc<Block>)>,
}

/// The edits a shared table holds; `None` when no build that counts them wrote it.
fn seen_of(seed: &SeedBlock) -> Option<Seen> {
    // yrs may read a whole number back as a float.
    let count = |n: &Value| n.as_u64().or_else(|| n.as_f64().map(|f| f as u64));
    Some(seed.attrs.get(SEEN)?.as_object()?.iter().filter_map(|(k, n)| Some((k.parse().ok()?, count(n)?))).collect())
}

fn attrs(b: &Block, seen: &Seen) -> Attributes {
    let mut out = map::opaque_attrs(b);
    out.insert(SEEN.to_owned(), Value::Object(seen.iter().map(|(c, n)| (c.to_string(), Value::from(*n))).collect()));
    out
}

impl LiveMap {
    /// The attributes that write table `after` over `id`, whose value was `before`.
    pub(crate) fn table_write(&mut self, live: &LiveDoc, id: u64, before: Option<&Arc<Block>>, after: &Arc<Block>) -> Attributes {
        let mut seen = live.block(id).as_ref().and_then(seen_of).unwrap_or_default();
        let own = self.table_edits.entry(id).or_default();
        own.count = own.count.max(seen.get(&self.space).copied().unwrap_or(0)) + 1;
        if let Some(before) = before {
            own.kept.push_back((own.count, before.clone(), after.clone()));
            if own.kept.len() > KEPT {
                own.kept.pop_front();
            }
        }
        seen.insert(self.space, own.count);
        attrs(after, &seen)
    }

    /// Another editor's write to table `id` arrived. When it was made without this editor's
    /// latest edits, they are made again on it; returns that update.
    pub(crate) fn table_received(&mut self, live: &mut LiveDoc, id: u64) -> Option<Vec<u8>> {
        let own = self.table_edits.get_mut(&id)?;
        let seed = live.block(id)?;
        // An older build's: nothing says what it holds.
        let mut seen = seen_of(&seed)?;
        let held = seen.get(&self.space).copied().unwrap_or(0);
        let last = own.kept.back().filter(|(n, ..)| *n > held)?.0;
        // Two editors typing at one place: each one's typing stays together, in one order.
        let mine_first = seen.keys().all(|c| self.space <= *c);
        let theirs = map::seed_block(&seed);
        let merged = own.kept.iter().filter(|(n, ..)| *n > held).fold(theirs, |now, (_, before, after)| merge_block(before, after, &now, mine_first));
        seen.insert(self.space, last);
        live.set_attrs(id, &attrs(&merged, &seen)).inspect_err(|e| log::warn!("live: two edits of a table were not merged: {e}")).ok()
    }

    /// This window took table `seed` from the shared document. Edits of its own that are not in it
    /// were undone here ([`LiveMap::table_received`] has put back any that lost), so they stay out.
    pub(crate) fn table_shown(&mut self, seed: &SeedBlock) {
        if let Some(own) = self.table_edits.get_mut(&seed.id) {
            let held = seen_of(seed).map_or(0, |seen| seen.get(&self.space).copied().unwrap_or(0));
            own.kept.retain(|(n, ..)| *n <= held);
        }
    }
}

/// The value only one side changed, or theirs when both did.
fn pick<T: PartialEq + Clone>(base: &T, mine: &T, theirs: &T) -> T {
    if theirs == base { mine.clone() } else { theirs.clone() }
}

/// `mine` and `theirs`, both made from `base`, as one block with both edits.
pub(crate) fn merge_block(base: &Arc<Block>, mine: &Arc<Block>, theirs: &Arc<Block>, mine_first: bool) -> Arc<Block> {
    if mine == theirs || base == mine {
        return theirs.clone();
    }
    if base == theirs {
        return mine.clone();
    }
    match (&**base, &**mine, &**theirs) {
        (Block::Para(b), Block::Para(m), Block::Para(t)) => Arc::new(Block::Para(merge_para(b, m, t, mine_first))),
        (Block::Table(b), Block::Table(m), Block::Table(t)) => Arc::new(Block::Table(merge_table(b, m, t, mine_first))),
        _ => theirs.clone(),
    }
}

fn merge_table(base: &Table, mine: &Table, theirs: &Table, mine_first: bool) -> Table {
    let mut out = theirs.clone();
    out.props = pick(&base.props, &mine.props, &theirs.props);
    out.grid = pick(&base.grid, &mine.grid, &theirs.grid);
    out.controls = pick(&base.controls, &mine.controls, &theirs.controls);
    out.rows = merge_list(&base.rows, &mine.rows, &theirs.rows, mine_first, true, |b, m, t| {
        let mut row: Row = t.clone();
        row.props = pick(&b.props, &m.props, &t.props);
        row.controls = pick(&b.controls, &m.controls, &t.controls);
        // A deleted column goes from every row, typed in or not: rows keep the same columns.
        row.cells = merge_list(&b.cells, &m.cells, &t.cells, mine_first, false, |b, m, t| {
            let mut cell: Cell = t.clone();
            cell.props = pick(&b.props, &m.props, &t.props);
            cell.controls = pick(&b.controls, &m.controls, &t.controls);
            cell.blocks = merge_blocks(&b.blocks, &m.blocks, &t.blocks, mine_first);
            cell
        });
        row
    });
    out
}

fn merge_blocks(base: &Blocks, mine: &Blocks, theirs: &Blocks, mine_first: bool) -> Blocks {
    let lines = base.len() != mine.len() || base.len() != theirs.len();
    if lines && let (Some(b), Some(m), Some(t)) = (paras(base), paras(mine), paras(theirs)) {
        // Enter or a join in the cell: its paragraphs are merged as one text, breaks included.
        return merge_paras(&b, &m, &t, mine_first).into_iter().map(|p| Arc::new(Block::Para(p))).collect();
    }
    merge_list(base, mine, theirs, mine_first, true, |b, m, t| merge_block(b, m, t, mine_first))
}

fn paras(blocks: &Blocks) -> Option<Vec<&Paragraph>> {
    blocks.iter().map(|b| b.as_para()).collect()
}

/// Which item of `new` each item of `base` became: equal items first (in order), then, between
/// two of those, one after the other. `None` is a removed item.
fn align<T: PartialEq>(base: &[T], new: &[T]) -> Vec<Option<usize>> {
    let front = base.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = base.len().min(new.len()) - front;
    let back = base.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    let (x, y) = (&base[front..base.len() - back], &new[front..new.len() - back]);
    let mut out: Vec<Option<usize>> = (0..front).map(Some).collect();
    // The longest run of equal items in order, unless the stretch is too long to look through.
    let mut pairs = Vec::new();
    if !x.is_empty() && !y.is_empty() && x.len().saturating_mul(y.len()) <= 1 << 14 {
        let w = y.len() + 1;
        let equal: Vec<bool> = x.iter().flat_map(|a| y.iter().map(move |b| a == b)).collect();
        let mut lcs = vec![0u32; (x.len() + 1) * w];
        for i in (0..x.len()).rev() {
            for j in (0..y.len()).rev() {
                lcs[i * w + j] = if equal[i * y.len() + j] { lcs[(i + 1) * w + j + 1] + 1 } else { lcs[(i + 1) * w + j].max(lcs[i * w + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < x.len() && j < y.len() {
            if equal[i * y.len() + j] {
                pairs.push((i, j));
                (i, j) = (i + 1, j + 1);
            } else if lcs[(i + 1) * w + j] >= lcs[i * w + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    pairs.push((x.len(), y.len()));
    let (mut i, mut j) = (0, 0);
    for (pi, pj) in pairs {
        while i < pi {
            out.push((j < pj).then_some(front + j));
            (i, j) = (i + 1, (j + 1).min(pj));
        }
        if pi < x.len() {
            out.push(Some(front + pj));
            (i, j) = (pi + 1, pj + 1);
        }
    }
    out.extend((new.len() - back..new.len()).map(Some));
    out
}

/// Lists with both sides' changes: an item both kept is merged, what either added is added, what
/// either removed goes, but (with `keep_typed`) an item one side removed and the other changed
/// stays, so nothing typed is dropped.
fn merge_list<T: PartialEq + Clone>(
    base: &[T],
    mine: &[T],
    theirs: &[T],
    mine_first: bool,
    keep_typed: bool,
    merge: impl Fn(&T, &T, &T) -> T,
) -> Vec<T> {
    let (am, at) = (align(base, mine), align(base, theirs));
    let (mut jm, mut jt) = (0, 0);
    let mut out = Vec::with_capacity(mine.len().max(theirs.len()) + 1);
    for i in 0..=base.len() {
        // What each side added before item `i`.
        let end = |a: &[Option<usize>], len: usize| a.iter().skip(i).find_map(|j| *j).unwrap_or(len);
        // Additions go right after the item they follow, so only up to the next kept one.
        let next = |a: &[Option<usize>], from: usize, len: usize| if i == base.len() || a[i].is_some() { end(a, len) } else { from };
        let (em, et) = (next(&am, jm, mine.len()), next(&at, jt, theirs.len()));
        let (x, y) = (&mine[jm..em.max(jm)], &theirs[jt..et.max(jt)]);
        if mine_first {
            out.extend_from_slice(x);
            out.extend_from_slice(y);
        } else {
            out.extend_from_slice(y);
            out.extend_from_slice(x);
        }
        (jm, jt) = (em.max(jm), et.max(jt));
        let Some(b) = base.get(i) else { break };
        let (m, t) = (am[i].map(|j| &mine[j]), at[i].map(|j| &theirs[j]));
        jm += usize::from(m.is_some());
        jt += usize::from(t.is_some());
        match (m, t) {
            (Some(m), Some(t)) if m == b || m == t => out.push(t.clone()),
            (Some(m), Some(t)) if t == b => out.push(m.clone()),
            (Some(m), Some(t)) => out.push(merge(b, m, t)),
            (Some(typed), None) | (None, Some(typed)) if keep_typed && typed != b => out.push(typed.clone()),
            _ => {}
        }
    }
    out
}

/// The char a paragraph's end stands as in [`Ch`]s.
const BREAK: char = '\u{2029}';

/// One char of a cell's text: with its formatting and the object it stands for, or the end of a
/// paragraph with what that paragraph sets.
#[derive(Clone)]
struct Ch {
    c: char,
    props: CharProps,
    object: Option<InlineObject>,
    end: Option<Paragraph>,
}

fn chars(paras: &[&Paragraph]) -> Vec<Ch> {
    let mut out = Vec::new();
    for p in paras {
        let mut objects = p.objects.iter();
        let mut runs = p.runs.iter();
        let mut run = runs.next();
        let mut left = run.map_or(0, |r| r.len);
        for c in p.text.chars() {
            while left == 0 && run.is_some() {
                run = runs.next();
                left = run.map_or(0, |r| r.len);
            }
            left = left.saturating_sub(c.len_utf8());
            let object = if c == OBJ { objects.next().cloned() } else { None };
            out.push(Ch { c, props: run.map(|r| r.props.clone()).unwrap_or_default(), object, end: None });
        }
        let mut end = Paragraph::new();
        end.props = p.props.clone();
        end.mark = p.mark.clone();
        end.section = p.section.clone();
        out.push(Ch { c: BREAK, props: CharProps::default(), object: None, end: Some(end) });
    }
    out
}

fn merge_para(base: &Paragraph, mine: &Paragraph, theirs: &Paragraph, mine_first: bool) -> Paragraph {
    let mut p = merge_paras(&[base], &[mine], &[theirs], mine_first).into_iter().next().unwrap_or_default();
    p.pid = theirs.pid;
    p
}

/// What one side did to a text: what it put before each base char (and at the end), and each
/// base char as it left it (`None` when it deleted it).
fn side(base: &[Ch], new: &[Ch]) -> (Vec<Vec<Ch>>, Vec<Option<Ch>>) {
    let text = |t: &[Ch]| t.iter().map(|c| c.c).collect::<String>();
    let mut ins: Vec<Vec<Ch>> = vec![Vec::new(); base.len() + 1];
    let mut kept: Vec<Option<Ch>> = vec![None; base.len()];
    let (mut i, mut j) = (0, 0);
    for e in diff::text_edits(&text(base), &text(new)) {
        while i < e.at {
            kept[i] = new.get(j).cloned();
            (i, j) = (i + 1, j + 1);
        }
        let n = e.ins.chars().count();
        ins[i].extend(new.iter().skip(j).take(n).cloned());
        (i, j) = (i + e.del, j + n);
    }
    while i < base.len() {
        kept[i] = new.get(j).cloned();
        (i, j) = (i + 1, j + 1);
    }
    (ins, kept)
}

/// Both sides' typing, deletes, formatting, splits and joins in a run of paragraphs.
fn merge_paras(base: &[&Paragraph], mine: &[&Paragraph], theirs: &[&Paragraph], mine_first: bool) -> Vec<Paragraph> {
    let b = chars(base);
    let ((mi, mk), (ti, tk)) = (side(&b, &chars(mine)), side(&b, &chars(theirs)));
    let mut all: Vec<Ch> = Vec::with_capacity(b.len());
    let kept = mk.into_iter().zip(tk).map(Some).chain(std::iter::once(None));
    for (i, ((x, y), kept)) in mi.into_iter().zip(ti).zip(kept).enumerate() {
        if mine_first {
            all.extend(x.into_iter().chain(y));
        } else {
            all.extend(y.into_iter().chain(x));
        }
        if let (Some((Some(x), Some(y))), Some(was)) = (kept, b.get(i)) {
            all.push(Ch {
                c: was.c,
                props: pick(&was.props, &x.props, &y.props),
                object: pick(&was.object, &x.object, &y.object),
                end: match (&was.end, &x.end, &y.end) {
                    (Some(b), Some(m), Some(t)) => {
                        let mut end = Paragraph::new();
                        end.props = pick(&b.props, &m.props, &t.props);
                        end.mark = pick(&b.mark, &m.mark, &t.mark);
                        end.section = pick(&b.section, &m.section, &t.section);
                        Some(end)
                    }
                    _ => None,
                },
            });
        }
    }
    let mut out = Vec::new();
    let mut p = Paragraph::new();
    p.runs.clear();
    for ch in all {
        if let Some(end) = ch.end {
            p.props = end.props;
            p.mark = end.mark;
            p.section = end.section;
            p.normalize();
            out.push(std::mem::replace(&mut p, Paragraph::new()));
            p.runs.clear();
            continue;
        }
        p.text.push(ch.c);
        p.runs.push(Run { len: ch.c.len_utf8(), props: ch.props });
        p.objects.extend(ch.object);
    }
    if !p.text.is_empty() || out.is_empty() {
        // Both sides joined the last paragraph away: its text stays a paragraph.
        p.normalize();
        out.push(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::para_block;

    fn cell(text: &str) -> Cell {
        Cell::with_text(text)
    }
    fn table(rows: &[&[&str]]) -> Arc<Block> {
        let rows = rows.iter().map(|r| Row { cells: r.iter().map(|t| cell(t)).collect(), ..Row::default() }).collect();
        Arc::new(Block::Table(Table { grid: vec![100.0, 100.0], rows, ..Table::default() }))
    }
    fn texts(b: &Arc<Block>) -> Vec<Vec<String>> {
        let text = |c: &Cell| c.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect::<Vec<_>>().join("|");
        b.as_table().unwrap().rows.iter().map(|r| r.cells.iter().map(text).collect()).collect()
    }
    fn both(base: &[&[&str]], mine: &[&[&str]], theirs: &[&[&str]]) -> Vec<Vec<String>> {
        let (b, m, t) = (table(base), table(mine), table(theirs));
        let one = merge_block(&b, &m, &t, true);
        assert_eq!(one, merge_block(&b, &t, &m, false), "both editors merge to the same table");
        texts(&one)
    }

    #[test]
    fn typing_in_two_cells_keeps_both() {
        assert_eq!(both(&[&["a", "b"], &["c", "d"]], &[&["a1", "b"], &["c", "d"]], &[&["a", "b"], &["c", "2d"]]), [["a1", "b"], ["c", "2d"]]);
    }

    #[test]
    fn typing_in_one_cell_keeps_both() {
        assert_eq!(both(&[&["one two", ""]], &[&["one1 two", ""]], &[&["one two2", ""]]), [["one1 two2", ""]]);
        assert_eq!(both(&[&["x", ""]], &[&["xm", ""]], &[&["xt", ""]]), [["xmt", ""]]);
        assert_eq!(both(&[&["one two", ""]], &[&["one", ""]], &[&["one two!", ""]]), [["one!", ""]]);
    }

    #[test]
    fn a_new_row_and_typing_elsewhere_keep_both() {
        assert_eq!(
            both(&[&["a", "b"], &["c", "d"]], &[&["a!", "b"], &["c", "d"]], &[&["a", "b"], &["c", "d"], &["", ""]]),
            [["a!", "b"], ["c", "d"], ["", ""]]
        );
        assert_eq!(both(&[&["a", "b"], &["c", "d"]], &[&["a", "b"]], &[&["a!", "b"], &["c", "d"]]), [["a!", "b"]]);
    }

    #[test]
    fn rows_added_while_the_other_types_in_several() {
        let base: &[&[&str]] = &[&["a", "b"], &["c", "d"], &["e", "f"]];
        assert_eq!(
            both(base, &[&["a1", "b"], &["c", "d"], &["e", "f1"]], &[&["a", "b2"], &["", ""], &["c", "d"], &["e", "f"]]),
            [["a1", "b2"], ["", ""], ["c", "d"], ["e", "f1"]]
        );
        // The row one removed and the other typed in stays; one nobody typed in goes.
        assert_eq!(both(base, &[&["a", "b"], &["e", "f"]], &[&["a", "b"], &["c!", "d"], &["e", "f"]]), [["a", "b"], ["c!", "d"], ["e", "f"]]);
        assert_eq!(both(base, &[&["a", "b"], &["e", "f"]], &[&["a", "b"], &["c", "d"], &["e", "f!"]]), [["a", "b"], ["e", "f!"]]);
    }

    #[test]
    fn a_column_added_while_the_other_types() {
        assert_eq!(
            both(&[&["a", "b"], &["c", "d"]], &[&["a", "", "b"], &["c", "", "d"]], &[&["a!", "b"], &["c", "d"]]),
            [["a!", "", "b"], ["c", "", "d"]]
        );
    }

    #[test]
    fn enter_in_a_cell_while_the_other_types_in_it() {
        let lines = |t: &[&str]| {
            let blocks: Blocks = t.iter().map(|t| para_block(Paragraph::with_text(t, CharProps::default()))).collect();
            Arc::new(Block::Table(Table {
                grid: vec![100.0],
                rows: vec![Row { cells: vec![Cell { blocks, ..Cell::empty() }], ..Row::default() }],
                ..Table::default()
            }))
        };
        let (b, m, t) = (lines(&["hello world"]), lines(&["hello", " world"]), lines(&["hello world!"]));
        assert_eq!(texts(&merge_block(&b, &m, &t, true)), [["hello| world!"]]);
        assert_eq!(texts(&merge_block(&b, &t, &m, false)), [["hello| world!"]]);
    }

    #[test]
    fn formatting_and_typing_in_one_paragraph_keep_both() {
        let bold = CharProps { bold: Some(true), ..CharProps::default() };
        let base = para_block(Paragraph::with_text("plain", CharProps::default()));
        let mine = para_block(Paragraph::with_text("plain", bold.clone()));
        let theirs = para_block(Paragraph::with_text("plain text", CharProps::default()));
        let got = merge_block(&base, &mine, &theirs, true);
        let p = got.as_para().unwrap();
        assert_eq!(p.text, "plain text");
        assert_eq!(p.runs.first().map(|r| (r.len, r.props.clone())), Some((5, bold)));
    }
}
