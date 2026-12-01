//! iced subscription to system events (second instance, media keys, notification area menu, shortcuts).

use super::startup;
use crate::app::Message;
use iced::futures::{Stream, stream};

/// System event stream. The receiver is handed over only once: a second subscription returns an empty stream.
pub fn subscription() -> iced::Subscription<Message> {
  iced::Subscription::run(events)
}

fn events() -> impl Stream<Item = Message> {
  stream::unfold(startup::take_events(), |receiver| async move {
    let mut receiver = receiver?;
    let event = receiver.recv().await?;
    Some((Message::System(event), Some(receiver)))
  })
}
