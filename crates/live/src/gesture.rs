//! A mouse gesture kept to what it hit (review W4c I-1).
//!
//! A table drag, a pen stroke and a picture drag are made of page points (`page`, `x`, `y`, ...)
//! that the engine hit-tests against the layout when the command runs. A step may wait for the
//! lock while another editor's step moves the page, and the points would then hit another cell
//! or nothing. So the gesture is anchored when it is made: [`attach`] finds the table cell, the
//! paragraph or the picture the first point is on (by the stable ids live editing keeps) and
//! stores every point as an offset from that target's top-left corner under the params' `gesture`
//! key; [`resolve`] runs when the step runs, finds the target again in the layout of the drained
//! document, and puts the points the same distance from it. A target that is gone ends the step
//! with [`crate::StepFailure::TargetGone`] and no change.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_doc::{Path, StoryRef};
use wordcraft_engine::Session;
use wordcraft_engine::layout::Placed;

use crate::{LiveMap, TableId};

/// The params key that carries the anchor.
pub const KEY: &str = "gesture";

/// How far from a cell a point may be and still hit that table (the move handle, the insert
/// buttons and the resize handle stand outside it).
const NEAR: f32 = 40.0;

/// The pairs of param names that are page points, per command; `None` for a command that is not
/// a page gesture.
fn points_of(id: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match id {
        "table.resizeDrag" | "table.moveDrag" => Some(&[("x", "y"), ("toX", "toY")]),
        "table.draw" => Some(&[("x0", "y0"), ("x1", "y1")]),
        "table.eraser" | "table.insertAt" | "table.fitColumn" => Some(&[("x", "y")]),
        // A picture dropped on a page place: moved the same way from where it stood.
        "arrange.bounds" => Some(&[("x", "y")]),
        _ => None,
    }
}

/// Whether `id` is a command whose page points [`attach`] keeps to a target.
pub fn is_gesture(id: &str) -> bool {
    points_of(id).is_some()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Target {
    /// Cell (`row`, `cell`) of the table with this stable id.
    Table { id: TableId, row: usize, cell: usize },
    /// The paragraph with this id (a pen stroke that draws a new table below it).
    Para { pid: u64 },
    /// The picture at byte `off` of the paragraph with this id.
    Picture { pid: u64, off: usize },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Anchor {
    target: Target,
    /// Each point: its two param names and its offset from the target's top-left corner.
    pts: Vec<(String, String, f32, f32)>,
}

fn num(params: &Value, k: &str) -> Option<f32> {
    params.get(k).and_then(Value::as_f64).map(|v| v as f32)
}

/// The top-level body block of `pid`.
fn block_of_pid(doc: &wordcraft_doc::Document, pid: u64) -> Option<usize> {
    doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.pid != 0 && p.pid == pid))
}

/// Where the target is now: its page and top-left corner.
fn origin(session: &mut Session, map: &LiveMap, target: &Target) -> Option<(usize, f32, f32)> {
    let layout = session.layout();
    let doc = &session.doc;
    match target {
        Target::Table { id, row, cell } => {
            let block = (0..doc.body.len()).find(|i| map.table_id_at(doc, *i) == Some(*id))?;
            layout.pages.iter().enumerate().find_map(|(pg, page)| {
                page.items.iter().find_map(|it| match it {
                    Placed::Cell { rect, covered: false, table, row: r, cell: c, story: StoryRef::Body, .. }
                        if *table == Path::top(block) && r == row && c == cell =>
                    {
                        Some((pg, rect.x, rect.y))
                    }
                    _ => None,
                })
            })
        }
        Target::Para { pid } => {
            let block = block_of_pid(doc, *pid)?;
            layout.pages.iter().enumerate().find_map(|(pg, page)| {
                page.items.iter().find_map(|it| match it {
                    Placed::Lines { story: StoryRef::Body, path, l0: 0, x, y, .. } if *path == Path::top(block) => Some((pg, *x, *y)),
                    _ => None,
                })
            })
        }
        Target::Picture { pid, off } => {
            let block = block_of_pid(doc, *pid)?;
            layout.pages.iter().enumerate().find_map(|(pg, page)| {
                page.items.iter().find_map(|it| match it {
                    Placed::Object { rect, story: StoryRef::Body, path, off: o, .. } if *path == Path::top(block) && o == off => {
                        Some((pg, rect.x, rect.y))
                    }
                    _ => None,
                })
            })
        }
    }
}

/// The target the point (`px`, `py`) of page `page` is on, for command `id`.
fn target_at(session: &mut Session, map: &LiveMap, id: &str, page: usize, px: f32, py: f32) -> Option<Target> {
    if id == "arrange.bounds" {
        let pos = &session.sel.anchor;
        let block = (pos.story == StoryRef::Body && pos.path.0.len() == 1).then(|| pos.path.last())?;
        let pid = session.doc.body.get(block)?.as_para()?.pid;
        return (pid != 0).then_some(Target::Picture { pid, off: pos.off });
    }
    let layout = session.layout();
    let items = &layout.pages.get(page)?.items;
    let hit = items.iter().find_map(|it| match it {
        Placed::Cell { rect, covered: false, table, row, cell, story: StoryRef::Body, .. }
            if table.0.len() == 1 && px >= rect.x - NEAR && px <= rect.x + rect.w + NEAR && py >= rect.y - NEAR && py <= rect.y + rect.h + NEAR =>
        {
            Some((table.last(), *row, *cell))
        }
        _ => None,
    });
    if let Some((block, row, cell)) = hit {
        let id = map.table_id_at(&session.doc, block)?;
        return Some(Target::Table { id, row, cell });
    }
    if id != "table.draw" {
        return None;
    }
    // A stroke outside any table: the paragraph above its start.
    let (block, _) = items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, l0: 0, y, .. } if path.0.len() == 1 && *y <= py => Some((path.last(), *y)),
            _ => None,
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let pid = session.doc.body.get(block)?.as_para()?.pid;
    (pid != 0).then_some(Target::Para { pid })
}

/// `params` of gesture command `id` with its anchor, made against the session's document as the
/// user sees it. Unchanged when `id` is no gesture, the params already carry an anchor, or no
/// target is under the first point (the command then runs as given).
pub fn attach(session: &mut Session, map: &LiveMap, id: &str, params: &Value) -> Value {
    let mut out = params.clone();
    let Some(pairs) = points_of(id) else { return out };
    if params.get(KEY).is_some() || params.get("to").is_some() {
        return out;
    }
    let (Some(page), Some(&(kx, ky))) = (params.get("page").and_then(Value::as_u64), pairs.first()) else { return out };
    let (Some(px), Some(py)) = (num(params, kx), num(params, ky)) else { return out };
    let Some(target) = target_at(session, map, id, page as usize, px, py) else { return out };
    let Some((at_page, ox, oy)) = origin(session, map, &target) else { return out };
    if at_page != page as usize && !matches!(target, Target::Table { .. }) {
        return out;
    }
    let pts = pairs.iter().filter_map(|(a, b)| Some((a.to_string(), b.to_string(), num(params, a)? - ox, num(params, b)? - oy))).collect();
    out[KEY] = serde_json::to_value(Anchor { target, pts }).unwrap_or(Value::Null);
    out
}

/// The params to run now: the anchored points put where their target is in the session's
/// document now; `params` itself when it has no anchor. `Err` when the target is gone.
pub fn resolve(session: &mut Session, map: &LiveMap, params: &Value) -> Result<Value, ()> {
    let Some(raw) = params.get(KEY) else { return Ok(params.clone()) };
    let anchor: Anchor = serde_json::from_value(raw.clone()).map_err(|_| ())?;
    let (page, ox, oy) = origin(session, map, &anchor.target).ok_or(())?;
    let mut out = params.clone();
    if let Some(map) = out.as_object_mut() {
        map.remove(KEY);
    }
    out["page"] = json!(page);
    for (a, b, dx, dy) in &anchor.pts {
        out[a.as_str()] = json!(ox + dx);
        out[b.as_str()] = json!(oy + dy);
    }
    Ok(out)
}
