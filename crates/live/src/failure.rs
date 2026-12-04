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
/// Steps are off because someone in the room runs an older editor.
pub const STEP_OLD_CLIENT: &str =
    "This feature is paused because someone in the file uses an older version of the editor. It works again when they reload.";
/// Steps are off because no document service that can save them is in the room.
pub const STEP_NO_SERVICE: &str = "This feature needs the document service, which is not running right now. Try again in a moment.";
/// An Undo of a step that someone else's later step overlaps; `{what}` from [`what_key`].
/// Values of a change wait for a picture or file that has not arrived after
/// [`crate::session::BLOB_STUCK_MS`]; the file is not saved meanwhile (review M-11).
pub const STEP_BLOB_STUCK: &str =
    "Part of a change is still waiting for a picture or file from another editor. The file is not saved until it arrives.";
/// A step the room did not take was put back, and Undo history went with it (review P-2).
pub const STEP_UNDO_RESET: &str = "That change could not be made, and the Undo history was cleared. Try the change again.";
pub const STEP_UNDO_CONFLICT: &str = "This Undo would change {what}, which someone else has changed since. It wasn't undone.";

/// Why the room takes no steps now: the `reason` expected next to `steps_available()`
/// (`Joined.step.reason`, `RoomCaps.reason`; review X-1, lanes R1/R2/W1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepsOff {
    /// Someone in the room runs an editor that names no schema or an older one.
    OldClient,
    /// No step-capable document service is in the room.
    NoService,
}

impl StepsOff {
    /// From the wire's `reason` (`old_client`, `no_service`); anything else is unknown.
    pub fn from_wire(reason: &str) -> Option<StepsOff> {
        match reason {
            "old_client" => Some(StepsOff::OldClient),
            "no_service" => Some(StepsOff::NoService),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            StepsOff::OldClient => "old_client",
            StepsOff::NoService => "no_service",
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
        }
    }

    /// The English text (the translation key) the holder is told, given why the room takes no
    /// steps when it said. [`STEP_UNDO_CONFLICT`] has a `{what}` to fill.
    pub fn text_key(self, off: Option<StepsOff>) -> &'static str {
        match self {
            StepFailure::TooLarge => STEP_TOO_LARGE,
            StepFailure::Offline => STEP_OFFLINE,
            StepFailure::Unavailable => match off {
                Some(StepsOff::OldClient) => STEP_OLD_CLIENT,
                Some(StepsOff::NoService) => STEP_NO_SERVICE,
                None => STEP_FAILED,
            },
            StepFailure::UndoConflict { .. } => STEP_UNDO_CONFLICT,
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
