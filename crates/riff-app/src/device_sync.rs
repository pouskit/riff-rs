//! Durable change records for device-to-device library synchronization.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Ordered logical revision. The device identifier breaks ties between concurrent edits.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Revision {
  counter: u64,
  device: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Record<T> {
  revision: Revision,
  /// A deletion is retained so a device that was offline cannot restore the item.
  value: Option<T>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Records<T> {
  clock: u64,
  records: BTreeMap<String, Record<T>>,
}

impl<T> Default for Records<T> {
  fn default() -> Self {
    Self {
      clock: 0,
      records: BTreeMap::new(),
    }
  }
}

impl<T> Records<T> {
  /// Records a local update or deletion. A clock exhausted by invalid data is never wrapped.
  pub fn change(&mut self, device: &str, id: String, value: Option<T>) -> bool {
    let Some(counter) = self.clock.checked_add(1) else {
      return false;
    };
    self.clock = counter;
    self.records.insert(
      id,
      Record {
        revision: Revision {
          counter,
          device: device.to_owned(),
        },
        value,
      },
    );
    true
  }

  /// Applies newer records and advances the logical clock past observed revisions.
  pub fn merge(&mut self, incoming: Self) -> bool {
    let mut changed = false;
    for (id, record) in incoming.records {
      self.clock = self.clock.max(record.revision.counter);
      if self
        .records
        .get(&id)
        .is_none_or(|current| record.revision > current.revision)
      {
        self.records.insert(id, record);
        changed = true;
      }
    }
    changed
  }

  pub fn items(&self) -> impl Iterator<Item = (&str, &T)> {
    self
      .records
      .iter()
      .filter_map(|(id, record)| record.value.as_ref().map(|value| (id.as_str(), value)))
  }
}

#[cfg(test)]
mod tests {
  use super::Records;

  #[test]
  fn an_offline_device_cannot_restore_a_deleted_item() {
    let mut online = Records::default();
    assert!(online.change("a", "track".into(), Some("old")));
    let mut offline = online.clone();
    assert!(online.change("a", "track".into(), None));
    assert!(offline.merge(online.clone()));
    assert_eq!(offline.items().count(), 0);
    assert!(!online.merge(offline));
  }

  #[test]
  fn concurrent_edits_converge_independently_of_exchange_order() {
    let mut left = Records::default();
    let mut right = Records::default();
    assert!(left.change("a", "playlist".into(), Some("first")));
    assert!(right.change("b", "playlist".into(), Some("second")));
    left.merge(right.clone());
    right.merge(left.clone());
    assert_eq!(left, right);
    assert_eq!(left.items().next(), Some(("playlist", &"second")));
  }
}
