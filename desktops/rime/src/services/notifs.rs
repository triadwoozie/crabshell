//! The notification daemon (replaces mako). Every notification is kept as
//! history until dismissed; the popups are what the toast stack shows.

use std::collections::HashSet;
use std::time::Duration;

use crabshell::prelude::*;

use crate::ui::{Panel, Ui};

const MAX_POPUPS: usize = 3;

#[derive(Clone, Copy)]
pub struct Notifs {
  pub dnd: Signal<bool>,
  pub history: ReadSignal<Vec<Notification>>,
  pub popups: ReadSignal<Vec<Notification>>,
  seen: Signal<HashSet<u32>>,
}

impl Notifs {
  pub fn new(cx: &Cx) -> Notifs {
    let server = cx.notifications();
    // a popup stays for the app's timeout if it set one, else 6 s; critical stays
    server.set_default_timeout(Duration::from_secs(6));
    server.set_body_markup(false);
    let dnd = cx.session_state("do not disturb", false);
    let seen = cx.signal(HashSet::<u32>::new());
    let history = server.list();
    let ui = Ui::get(cx);
    let quiet = server.clone();
    server.on_notification(move |n| {
      let open = ui.open.get_untracked() == Panel::Notifs;
      let silenced = dnd.get_untracked() && n.urgency != Urgency::Critical;
      // the open notification center lists it already
      if silenced || open {
        quiet.hide_popup(n.id);
      }
      if open {
        seen.update(|all| {
          all.insert(n.id);
        });
      } else if seen.with_untracked(|all| all.contains(&n.id)) {
        // Re-mark unseen if an app replaces an existing notification id.
        seen.update(|all| {
          all.remove(&n.id);
        });
      }
    });
    // Opening the notification center marks every current notification seen.
    let hide = server.clone();
    cx.effect(move || {
      if ui.open.get() == Panel::Notifs {
        let ids: Vec<u32> = history.with(|all| all.iter().map(|n| n.id).collect());
        for &id in &ids {
          hide.hide_popup(id);
        }
        if seen.with_untracked(|all| ids.iter().any(|id| !all.contains(id))) {
          seen.update(|all| all.extend(ids));
        }
      }
    });
    // Drop seen ids once their notifications leave history.
    cx.effect(move || {
      let live: HashSet<u32> = history.with(|all| all.iter().map(|n| n.id).collect());
      if seen.with_untracked(|all| all.iter().any(|id| !live.contains(id))) {
        seen.update(|all| all.retain(|id| live.contains(id)));
      }
    });
    let popups = server.popups();
    let trim = server.clone();
    cx.effect(move || {
      // newest first: the oldest beyond three leave the stack
      for n in popups.with(|all| {
        all
          .iter()
          .skip(MAX_POPUPS)
          .map(|n| n.id)
          .collect::<Vec<_>>()
      }) {
        trim.hide_popup(n);
      }
    });
    Notifs {
      dnd,
      history,
      popups,
      seen,
    }
  }

  /// Whether any notification in history hasn't been seen by opening the
  /// notification center.
  pub fn has_unread(self) -> bool {
    self.history.with(|h| {
      self
        .seen
        .with(|seen| h.iter().any(|n| !seen.contains(&n.id)))
    })
  }

  /// Whether any unseen notification in history is critical.
  pub fn has_unread_critical(self) -> bool {
    self.history.with(|h| {
      self.seen.with(|seen| {
        h.iter()
          .any(|n| n.urgency == Urgency::Critical && !seen.contains(&n.id))
      })
    })
  }

  // md-bell F009A, md-bell_off F009B (dnd), md-bell_badge F116B (unread)
  pub fn glyph(self) -> u32 {
    if self.dnd.get() { 0xF009B } else { 0xF009A }
  }
}

/// Focuses the open window that sent `n`. Returns `true` if one was activated.
pub fn focus_app(cx: &Cx, n: &Notification) -> bool {
  let id = cx.notification_toplevel(n);
  if let Some(id) = id {
    cx.toplevels().activate(id);
  }
  id.is_some()
}
