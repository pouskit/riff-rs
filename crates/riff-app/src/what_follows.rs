//! What plays after a list, and the endless radio of "For you".

use crate::app::{App, Effect};

impl App {
  /// The engine has answered what follows the current song, or never will.
  pub(crate) const fn next_answered(&self, _answered: bool) -> Vec<Effect> {
    Vec::new()
  }
}
