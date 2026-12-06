//! Why a step did not happen, and what the holder is told: one table for the step driver
//! ([`crate::LiveEditing`]) and the window (lane W2, which drafted it in `ui-egui` and reads it
//! from here). English strings are the translation keys; the window looks them up.

/// The holder's text when a step could not be made: the lock was lost or timed out, the link
/// dropped, the relay refused it, or its change could not be carried exactly. The one constant
/// for this text (review X-4).
pub const STEP_FAILED: &str = "That change could not be made, try again.";
/// The change is larger than one step takes.
pub const STEP_TOO_LARGE: &str = "That change is too large to make while others are editing.";
/// No link to the other editors (the same English as craft-live's `ORDERED_OFFLINE`).
pub const STEP_OFFLINE: &str = "This change needs the connection to the other editors. Try again once you are reconnected.";
/// Steps are off because someone in the room runs an older or different editor: one that names
/// no steps capability, or a different `_xN` extras format (`old_peer`).
pub const STEP_OLD_CLIENT: &str =
    "This feature is paused because someone in the file uses an older or different version of the editor. It works again when they reload.";
/// Steps are off because no document service that can save them is in the room.
pub const STEP_NO_SERVICE: &str = "This feature needs the document service, which is not running right now. Try again in a moment.";
/// Values of a change wait for a picture or file that has not arrived after
/// [`crate::session::BLOB_STUCK_MS`]; the file is not saved meanwhile (review M-11).
pub const STEP_BLOB_STUCK: &str =
    "Part of a change is still waiting for a picture or file from another editor. The file is not saved until it arrives.";
/// A mouse gesture's target (a table, a paragraph or a picture) was changed by someone else
/// before the step ran: nothing was done, and trying the same gesture again would aim at
/// nothing, so this text does not say "try again".
pub const STEP_TARGET_GONE: &str = "The table or picture you pointed at was changed by someone else, so nothing was done.";
/// A step the room did not take was put back, and Undo history went with it (review P-2).
pub const STEP_UNDO_RESET: &str = "That change could not be made, and the Undo history was cleared. Try the change again.";
/// An Undo of a step that someone else's later step overlaps; `{what}` from [`what_key`].
pub const STEP_UNDO_CONFLICT: &str = "This Undo would change {what}, which someone else has changed since. It wasn't undone.";

/// Steps are switched off for the room (the relay's kill switch, `reason: off`).
pub const STEP_OFF: &str = "This feature is turned off while others are editing.";
/// This editor's ticket has no step right (`reason: no_right`).
pub const STEP_NO_RIGHT: &str = "You can't make this change while others are editing: your access does not include it.";
/// The holder's text when the room refuses a step from a read ticket: the same words as
/// craft-live's read-only status (design 4.1, last row: today's texts).
pub const STEP_READ_ONLY: &str = "This file is read-only for you.";
/// The room takes no steps now, for a reason this build does not know.
pub const STEP_PAUSED: &str = "This feature is paused while others are editing. Try again in a moment.";

/// Why the room takes no steps now: the relay's `reason` (`Joined.step.reason`,
/// `RoomCaps.reason`, `step_unavailable`), read with collab-craft's `REASON_*` codes (design 14).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepsOff {
    /// Someone in the room runs an editor that names no steps capability, or one with a different
    /// `_xN` extras format (`old_peer`).
    OldPeer,
    /// No step-capable document service is in the room (`no_saver`).
    NoSaver,
    /// Steps are switched off (`off`).
    Off,
    /// This editor's ticket has no step right (`no_right`).
    NoRight,
    /// A reason a later relay gives that this build does not know.
    Other,
}

impl StepsOff {
    /// From the wire's `reason`; an unknown one is [`StepsOff::Other`].
    pub fn from_wire(reason: &str) -> StepsOff {
        match reason {
            craft_collab::REASON_OLD_PEER => StepsOff::OldPeer,
            craft_collab::REASON_NO_SAVER => StepsOff::NoSaver,
            craft_collab::REASON_OFF => StepsOff::Off,
            craft_collab::REASON_NO_RIGHT => StepsOff::NoRight,
            _ => StepsOff::Other,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            StepsOff::OldPeer => craft_collab::REASON_OLD_PEER,
            StepsOff::NoSaver => craft_collab::REASON_NO_SAVER,
            StepsOff::Off => craft_collab::REASON_OFF,
            StepsOff::NoRight => craft_collab::REASON_NO_RIGHT,
            StepsOff::Other => "other",
        }
    }

    /// The English text (the translation key) for it.
    pub fn text_key(self) -> &'static str {
        match self {
            StepsOff::OldPeer => STEP_OLD_CLIENT,
            StepsOff::NoSaver => STEP_NO_SERVICE,
            StepsOff::Off => STEP_OFF,
            StepsOff::NoRight => STEP_NO_RIGHT,
            StepsOff::Other => STEP_PAUSED,
        }
    }
}

/// Why this editor's own step did not happen (design 2.7 holder table, section 3, review X-2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepFailure {
    /// Asked for 10 s without a grant (`GIVE_UP_MS`).
    GaveUp,
    /// The lease ran out before the op was ordered.
    Timeout,
    /// `lock_lost`, or the relay fenced the op.
    LockLost,
    /// The link dropped before the op was ordered.
    LinkLost,
    /// The replica broke while the step ran.
    ReplicaBroken,
    /// The relay could not take the lock now (`retry`; Valkey unreachable).
    Retry,
    /// The change could not be carried exactly (`MapError::Step`, `MapError::NoSpace`).
    NotShared,
    /// Larger than the room takes in one step (`max_bytes` measured here, or `step_too_large`).
    TooLarge,
    /// No link to the other editors.
    Offline,
    /// `step_unavailable`: the room takes no steps now; why is [`StepsOff`], read from the room.
    Unavailable,
    /// `step_rate`: the guard against a client looping. Owner decision (design section 12): no
    /// user-visible rate limit, so it reads as any other failure.
    Rate,
    /// An Undo (or Redo) of a step would change `kind`, which someone else changed since.
    UndoConflict { kind: &'static str },
    /// The blob store did not take the step's bytes (review G-3): nothing was sent, and the
    /// bytes never go inline over the cap instead. Trying again may work.
    UploadFailed,
    /// `step_no_right`: this editor's ticket has no step right (review m-3). Lasting, so it
    /// never reads "try again in a moment".
    NoRight,
    /// `step_read_only`, or a read ticket: the file is read-only for this editor.
    ReadOnly,
    /// A mouse gesture (a table drag, a pen stroke, a picture drag) was kept to the table,
    /// paragraph or picture it hit; by the time the step ran, that target was gone (another
    /// editor deleted it). Nothing was done.
    TargetGone,
}

impl StepFailure {
    /// The failure a refused mapping call means under a step (review X-2): a change that cannot
    /// be carried exactly, or one made before the relay granted a client space. `None` for a
    /// refusal that is not a step's.
    pub fn of_map_error(e: &crate::MapError) -> Option<StepFailure> {
        match e {
            crate::MapError::Step { why: crate::extras::ExtrasError::Upload(_), .. } => Some(StepFailure::UploadFailed),
            crate::MapError::Step { .. } | crate::MapError::NoSpace { .. } => Some(StepFailure::NotShared),
            crate::MapError::Live(_) => Some(StepFailure::ReplicaBroken),
            crate::MapError::NotShareable { .. } => None,
        }
    }

    /// The outcome named in the host report and the log.
    pub fn code(self) -> &'static str {
        match self {
            StepFailure::GaveUp => "gave_up",
            StepFailure::Timeout => "timeout",
            StepFailure::LockLost => "lock_lost",
            StepFailure::LinkLost => "link_lost",
            StepFailure::ReplicaBroken => "replica_broken",
            StepFailure::Retry => "retry",
            StepFailure::NotShared => "not_shared",
            StepFailure::TooLarge => "too_large",
            StepFailure::Offline => "offline",
            StepFailure::Unavailable => "unavailable",
            StepFailure::Rate => "rate",
            StepFailure::UndoConflict { .. } => "undo_conflict",
            StepFailure::UploadFailed => "upload_failed",
            StepFailure::NoRight => "no_right",
            StepFailure::ReadOnly => "read_only",
            StepFailure::TargetGone => "target_gone",
        }
    }

    /// The English text (the translation key) the holder is told, given why the room takes no
    /// steps when it said. [`STEP_UNDO_CONFLICT`] has a `{what}` to fill.
    pub fn text_key(self, off: Option<StepsOff>) -> &'static str {
        match self {
            StepFailure::TooLarge => STEP_TOO_LARGE,
            StepFailure::Offline => STEP_OFFLINE,
            StepFailure::Unavailable => off.map_or(STEP_PAUSED, StepsOff::text_key),
            StepFailure::UndoConflict { .. } => STEP_UNDO_CONFLICT,
            StepFailure::NoRight => STEP_NO_RIGHT,
            StepFailure::ReadOnly => STEP_READ_ONLY,
            StepFailure::TargetGone => STEP_TARGET_GONE,
            StepFailure::GaveUp
            | StepFailure::Timeout
            | StepFailure::LockLost
            | StepFailure::LinkLost
            | StepFailure::ReplicaBroken
            | StepFailure::Retry
            | StepFailure::NotShared
            | StepFailure::Rate
            | StepFailure::UploadFailed => STEP_FAILED,
        }
    }
}

/// The `{what}` phrase for a step's `kind` (design 4.1), English; the window translates it in
/// context `step`.
pub fn what_key(kind: &str) -> &'static str {
    match kind {
        "layout" => "the page layout",
        "headers" => "headers and footers",
        "styles" => "the styles",
        "lists" => "the list formatting",
        "table" => "a table",
        "picture" => "a picture",
        "refs" => "references and fields",
        "review" => "comments and changes",
        "sheet" => "the sheets",
        "design" => "the slide design",
        _ => "the document",
    }
}

/// The key of the one "not run yet" result (review X-5): a command [`crate::LiveEditing::run`]
/// accepted as a step that runs on a later pump (asked for the lock, waiting for another
/// editor's step, or for the room to drain), or one the window kept to run later (lane W2's
/// queue). Its result comes later ([`crate::LiveEditing::take_step_outcomes`]).
pub const PENDING: &str = "queued";

/// The `step` value of a step command that [`crate::LiveEditing::run`] accepted and that waits
/// for its turn: the window's `waits_for_step` (lane W2) holds the input typed after it
/// (review M-1).
pub const STEP_WAITING: &str = "waiting";

/// The result of a step command that has not run yet: `{"queued": true, "step": "waiting"}`
/// ([`PENDING`], [`STEP_WAITING`]). Its outcome comes later
/// ([`crate::LiveEditing::take_step_outcomes`]).
pub fn pending_outcome() -> serde_json::Value {
    serde_json::json!({ PENDING: true, "step": STEP_WAITING })
}

/// Whether `result` says the command has not run yet ([`pending_outcome`]), so nothing that
/// follows a command's own result (a selection, Recently Used) may act on it.
pub fn is_pending(result: &serde_json::Value) -> bool {
    result.get(PENDING).and_then(serde_json::Value::as_bool) == Some(true)
}

/// The `step` value of a step command that ended in its own [`crate::LiveEditing::run`] without
/// happening: its failure is its outcome ([`crate::LiveEditing::take_step_outcomes`]), which the
/// window shows once, so the call itself reports nothing more (review Q-4).
pub const STEP_REPORTED: &str = "failed";

/// The result of a step command whose failure is already its outcome:
/// `{"queued": true, "step": "failed"}` ([`PENDING`], [`STEP_REPORTED`]). Like
/// [`pending_outcome`], nothing that follows a command's own result may act on it.
pub fn reported_outcome() -> serde_json::Value {
    serde_json::json!({ PENDING: true, "step": STEP_REPORTED })
}

/// While the room takes no steps for `off` (the switch is off, no document service, no step
/// right), a step command is refused with the text it gave before steps existed: the
/// per-command lock text (design 6.3, rows 18-19). `None` for an old editor in the room (its own
/// text) or a reason this build does not know: those are reported as the step's failure.
pub fn steps_off_refusal(off: StepsOff, id: &str) -> Option<&'static str> {
    matches!(off, StepsOff::Off | StepsOff::NoRight | StepsOff::NoSaver).then(|| crate::session::command_text(id))
}
