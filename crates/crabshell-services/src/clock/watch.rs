//! Sets the clocks right after a suspend and on a new time zone, which
//! logind and timedated announce on the system bus.

use std::collections::HashMap;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::Rc;
use std::task::Poll;

use zbus::export::futures_core::Stream;
use zbus::{MatchRule, Message, MessageStream};

use super::Clocks;

impl Clocks {
  /// Acts on a signal from logind or timedated. A bad one is logged.
  fn on_message(self: &Rc<Self>, message: &Message) {
    let body = message.body();
    match message.header().member().map(|member| member.as_str()) {
      Some("PrepareForSleep") => match body.deserialize::<bool>() {
        Ok(true) => {}
        Ok(false) => self.resync(),
        Err(error) => tracing::warn!(%error, "a bad PrepareForSleep from logind"),
      },
      Some("PropertiesChanged") => {
        match body.deserialize::<(&str, HashMap<&str, zbus::Variant<'_>>, Vec<&str>)>() {
          Ok((_, changed, invalidated))
            if changed.contains_key("Timezone") || invalidated.contains(&"Timezone") =>
          {
            tracing::info!(zone = self.zone().iana_name(), "the time zone changed");
            self.resync();
          }
          Ok(_) => {}
          Err(error) => tracing::warn!(%error, "a bad PropertiesChanged from timedated"),
        }
      }
      _ => {}
    }
  }
}

/// Re-syncs `clocks` when the machine resumes and when timedated changes
/// the time zone, for as long as the bus is there.
pub(super) async fn watch(clocks: Rc<Clocks>, bus: zbus::Address) {
  let (mut sleep, mut zone) = match subscribe(bus).await {
    Ok(streams) => streams,
    Err(error) => {
      tracing::info!(
          %error,
          "no system bus: the clock won't re-sync after a suspend or a time zone change"
      );
      return;
    }
  };
  // For a resume before the match rules were in, which nobody heard.
  clocks.resync();
  loop {
    let next = poll_fn(|cx| match Pin::new(&mut sleep).poll_next(cx) {
      Poll::Pending => Pin::new(&mut zone).poll_next(cx),
      ready => ready,
    });
    match next.await {
      Some(Ok(message)) => clocks.on_message(&message),
      Some(Err(error)) => tracing::warn!(%error, "a bad message on the system bus"),
      None => {
        tracing::info!("the system bus closed: the clock no longer re-syncs");
        return;
      }
    }
  }
}

/// Connects to the system bus and subscribes to logind's `PrepareForSleep`
/// and timedated's `PropertiesChanged`. Match rules only: a proxy would
/// read properties first, which starts logind and timedated if they are
/// not running.
async fn subscribe(bus: zbus::Address) -> zbus::Result<(MessageStream, MessageStream)> {
  let connection = zbus::connection::Builder::address(bus).build().await?;
  let signal = || MatchRule::builder().msg_type(zbus::message::Type::Signal);
  let sleep = signal()
    .sender("org.freedesktop.login1")
    .path("/org/freedesktop/login1")
    .interface("org.freedesktop.login1.Manager")
    .member("PrepareForSleep")
    .build()?;
  let zone = signal()
    .sender("org.freedesktop.timedate1")
    .path("/org/freedesktop/timedate1")
    .interface("org.freedesktop.DBus.Properties")
    .member("PropertiesChanged")
    .arg(0, "org.freedesktop.timedate1")
    .build()?;
  Ok((
    MessageStream::for_match_rule(sleep, &connection, None).await?,
    MessageStream::for_match_rule(zone, &connection, None).await?,
  ))
}
