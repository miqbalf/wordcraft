//! The link's own step machine (lane W1 over craft-live R3) as the window reads it: craft-live's
//! transitions and `wordcraft-live`'s outcomes of this editor's step commands, in one feed.

use craft_collab::Hub;
use wordcraft_live::{LiveEditing, StepOutcome, machine};

use super::{Holding, Pause, StepEvent, StepLink, StepsOff};

impl<H: Hub> StepLink for LiveEditing<H> {
    fn paused(&self) -> Option<Pause> {
        self.step_pause().cloned()
    }

    fn holding(&self) -> Option<Holding> {
        self.step_holding()
    }

    /// craft-live's transitions first, then how this editor's step commands ended. A failure
    /// comes from the outcomes only: they carry the app's own reasons (an undo conflict, a
    /// failed upload) and say once whether the step was taken back.
    fn take_events(&mut self) -> Vec<StepEvent> {
        let mut out: Vec<StepEvent> = self.take_step_events().into_iter().filter_map(of_machine).collect();
        for (at_ms, o) in self.take_step_outcomes_timed() {
            out.push(match o {
                StepOutcome::Ran(r) => StepEvent::StepRan { at_ms, id: r.command, params: r.params, result: r.result.map_err(|e| e.to_string()) },
                StepOutcome::Failed { why, .. } | StepOutcome::TakenBack { why, .. } => StepEvent::Failed { at_ms, why },
                StepOutcome::UndoReset { .. } => StepEvent::UndoReset { at_ms },
            });
        }
        out
    }

    fn own_pending(&self) -> bool {
        self.step_waiting().is_some() || self.step_queued() > 0
    }

    fn set_standby(&mut self, on: bool) {
        LiveEditing::set_standby(self, on);
    }

    fn closing(&mut self) {
        LiveEditing::closing(self);
    }

    fn steps_off(&self) -> Option<StepsOff> {
        LiveEditing::steps_off(self)
    }
}

/// The window's event for one of craft-live's, or none: its `Failed` is the outcome's, and its
/// `Drained` has no mark.
fn of_machine(e: machine::StepEvent) -> Option<StepEvent> {
    Some(match e {
        machine::StepEvent::Paused { at_ms, pause } => StepEvent::Paused { at_ms, pause },
        machine::StepEvent::Applied { at_ms, token } => StepEvent::Applied { at_ms, token },
        machine::StepEvent::Resumed { at_ms, token, why } => StepEvent::Resumed { at_ms, token, why },
        machine::StepEvent::Asked { at_ms, kind, slow } => StepEvent::Asked { at_ms, kind, slow },
        machine::StepEvent::Denied { at_ms, holder } => StepEvent::Denied { at_ms, holder },
        machine::StepEvent::Granted { at_ms, token } => StepEvent::Granted { at_ms, token },
        machine::StepEvent::Ran { at_ms } => StepEvent::Ran { at_ms },
        machine::StepEvent::Sent { at_ms } => StepEvent::Sent { at_ms },
        machine::StepEvent::Done { at_ms, changed } => StepEvent::Done { at_ms, changed },
        machine::StepEvent::Drained { .. } | machine::StepEvent::Failed { .. } => return None,
    })
}
