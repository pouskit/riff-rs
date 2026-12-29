//! The row of the moment, first on the home.

use crate::app::{App, Effect};

impl App {
  /// The engine has answered the row of the moment, or never will.
  pub(crate) const fn now_answered(&self, _answered: bool) -> Vec<Effect> {
    Vec::new()
  }
}
