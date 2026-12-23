//! Moving a program that is already running into a systemd scope of its
//! own, over D-Bus.

use std::rc::Rc;

use super::scope_unit_name;
use crate::Shared;
use crate::dbus::CALL_TIMEOUT;

/// The systemd user manager on the session bus, for transient app scopes.
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// Moves `pid` into a transient systemd user scope under `app.slice` when
/// systemd is running on the session bus, so restarting the shell's service
/// doesn't kill launched applications or bill their memory to the service.
pub(super) fn move_to_systemd_scope(shared: &Rc<Shared>, pid: u32, label: &str, description: &str) {
  let Some(address) = shared.config.session_bus.clone() else {
    return;
  };
  let unit = scope_unit_name(label, pid);
  let description = if description.is_empty() {
    label.to_owned()
  } else {
    description.to_owned()
  };
  let shared = Rc::clone(shared);
  Rc::clone(&shared).spawn(async move {
    match start_transient_scope(&shared, address, &unit, pid, &description).await {
      Ok(()) => tracing::debug!(pid, unit, "placed launched program in a systemd user scope"),
      Err(error) if systemd_absent_or_exited(&error) => {
        tracing::debug!(pid, unit, %error, "didn't place launched program in a systemd scope");
      }
      Err(error) => {
        tracing::warn!(pid, unit, %error, "couldn't place launched program in a systemd scope");
      }
    }
  });
}

/// Calls `org.freedesktop.systemd1.Manager.StartTransientUnit` on a one-shot
/// session-bus connection to place `pid` in `unit` under `app.slice`.
async fn start_transient_scope(
  shared: &Shared,
  address: zbus::Address,
  unit: &str,
  pid: u32,
  description: &str,
) -> zbus::Result<()> {
  let connection = zbus::connection::Builder::address(address).build().await?;
  let mut properties: Vec<(&str, zbus::Variant<'_>)> = vec![
    ("PIDs", zbus::Variant::from(vec![pid])),
    ("CollectMode", zbus::Variant::from("inactive-or-failed")),
    ("Slice", zbus::Variant::from("app.slice")),
  ];
  if !description.is_empty() {
    properties.push(("Description", zbus::Variant::from(description)));
  }
  let aux: Vec<(&str, Vec<(&str, zbus::Variant<'_>)>)> = Vec::new();
  let body = (unit, "fail", properties, aux);
  let call = connection.call_method(
    Some(SYSTEMD),
    SYSTEMD_PATH,
    Some(SYSTEMD_MANAGER),
    "StartTransientUnit",
    &body,
  );
  shared.timeout(CALL_TIMEOUT, call).await.map(drop)
}

/// Whether `error` says systemd isn't running on the session bus or the
/// launched process already exited before systemd could move it.
fn systemd_absent_or_exited(error: &zbus::Error) -> bool {
  const EXPECTED: [&str; 5] = [
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
    "org.freedesktop.DBus.Error.UnknownObject",
    "org.freedesktop.DBus.Error.UnknownMethod",
    "org.freedesktop.systemd1.NoSuchProcess",
  ];
  match error {
    zbus::Error::MethodError(name, _, _) => EXPECTED.contains(&name.as_str()),
    zbus::Error::FDO(error) => matches!(
      **error,
      zbus::fdo::Error::ServiceUnknown(_)
        | zbus::fdo::Error::NameHasNoOwner(_)
        | zbus::fdo::Error::UnknownObject(_)
        | zbus::fdo::Error::UnknownMethod(_)
    ),
    _ => false,
  }
}
