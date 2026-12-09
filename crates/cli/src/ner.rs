//! Turns named-entity recognition on or off for `nemo process`, with the
//! messages of the command line.

use nemo_core::{Detector, Plan};
use nemo_host::{NerError, NerState};

/// Attaches the installed model to `detector` unless `disabled`. Without a
/// model one line says how to install it; a damaged or incompatible model
/// stops the run, never falling back to the rules in silence.
pub fn attach(
    detector: &mut Detector,
    disabled: bool,
    plan: &Plan,
    images: bool,
) -> anyhow::Result<NerState> {
    match nemo_host::attach(detector, disabled, plan, images) {
        Ok(NerState::NoModel) => {
            eprintln!(
                "nemo: no NER model installed, so only the rules run; \
                 install one with `nemo model install`"
            );
            Ok(NerState::NoModel)
        }
        Ok(state) => Ok(state),
        Err(NerError::Damaged(cause)) => Err(anyhow::anyhow!(
            "the NER model is damaged or incompatible ({cause}); \
             reinstall it with `nemo model install`"
        )),
        Err(error) => Err(error.into()),
    }
}
