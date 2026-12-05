//! Why a step did not happen and what the holder reads (design 4.1): `wordcraft-live`'s table
//! (lane W1), which the window translates ([`super::steps::failure_text`]). One table for the
//! link and the window, so a failure is worded the same wherever it is shown.

pub use wordcraft_live::failure::{
    STEP_BLOB_STUCK, STEP_FAILED, STEP_NO_RIGHT, STEP_NO_SERVICE, STEP_OFF, STEP_OFFLINE, STEP_OLD_CLIENT, STEP_PAUSED, STEP_READ_ONLY,
    STEP_TARGET_GONE, STEP_TOO_LARGE, STEP_UNDO_CONFLICT, STEP_UNDO_RESET, StepFailure, StepsOff, what_key,
};
