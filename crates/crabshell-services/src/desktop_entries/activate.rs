//! Starting an application over D-Bus, as the Desktop Entry
//! Specification has it.

use std::collections::HashMap;
use std::rc::Rc;

use zbus::OwnedObjectPath;
use zbus::names::WellKnownName;

use super::{DesktopEntry, Service, run};
use crate::Shared;
use crate::dbus::CALL_TIMEOUT;

/// The interface a D-Bus activatable application is started through.
const APPLICATION: &str = "org.freedesktop.Application";

/// Starts `app`, or its `action`, over D-Bus with the activation `token`
/// if one came, or with `exec` when no D-Bus call reached it.
pub(super) fn start(
  service: &Rc<Service>,
  app: DesktopEntry,
  exec: String,
  action: Option<String>,
  token: Option<String>,
) {
  let id = app.id.as_str();
  let Some(path) = object_path(id) else {
    tracing::warn!(
      id,
      "the application's ID isn't a D-Bus name, so it can't start over D-Bus"
    );
    return run(service, &app, &exec, token.as_deref());
  };
  let Some(address) = service.shared.config.session_bus.clone() else {
    tracing::warn!(id, "no session bus to start the application over D-Bus");
    return run(service, &app, &exec, token.as_deref());
  };
  let service = Rc::clone(service);
  let shared = Rc::clone(&service.shared);
  shared.spawn(async move {
    let token = token.as_deref();
    let activated = activate(
      &service.shared,
      address,
      &app.id,
      path,
      action.as_deref(),
      token,
    );
    match activated.await {
      Ok(()) => {}
      Err((error, true)) => {
        tracing::warn!(id = app.id, %error, "couldn't start the application over D-Bus");
        run(&service, &app, &exec, token);
      }
      // It may have started all the same, and a second would open twice.
      Err((error, false)) => tracing::warn!(
        id = app.id,
        %error,
        "the application didn't answer its start over D-Bus; not running its Exec"
      ),
    }
  });
}

/// The object path of the application with ID `id`, as the Desktop
/// Entry Specification derives it, or `None` when `id` isn't a D-Bus
/// well-known name.
pub(super) fn object_path(id: &str) -> Option<OwnedObjectPath> {
  WellKnownName::try_from(id).ok()?;
  let path = format!("/{}", id.replace('.', "/").replace('-', "_"));
  OwnedObjectPath::try_from(path).ok()
}

/// Calls `Activate`, or `ActivateAction` for `action`, on the
/// application `id` at `path` on the session bus, which starts it first
/// if it isn't running, with the activation `token` in its platform
/// data. An error comes with whether the call surely never reached the
/// app: no bus, or a refusal from the bus or from an app without that
/// object or method.
async fn activate(
  shared: &Shared,
  address: zbus::Address,
  id: &str,
  path: OwnedObjectPath,
  action: Option<&str>,
  token: Option<&str>,
) -> Result<(), (zbus::Error, bool)> {
  let built = zbus::connection::Builder::address(address).build().await;
  let connection = built.map_err(|error| (error, true))?;
  let mut platform_data = HashMap::<&str, zbus::Variant<'_>>::new();
  if let Some(token) = token {
    platform_data.insert("activation-token", token.into());
    platform_data.insert("desktop-startup-id", token.into());
  }
  let (destination, interface) = (Some(id), Some(APPLICATION));
  let reply = match action {
    None => {
      let body = (platform_data,);
      let call = connection.call_method(destination, &path, interface, "Activate", &body);
      shared.timeout(CALL_TIMEOUT, call).await
    }
    Some(action) => {
      let body = (action, Vec::<zbus::Variant<'_>>::new(), platform_data);
      let call = connection.call_method(destination, &path, interface, "ActivateAction", &body);
      shared.timeout(CALL_TIMEOUT, call).await
    }
  };
  reply.map(drop).map_err(|error| {
    let refused = refused(&error);
    (error, refused)
  })
}

/// Whether `error` says the call reached no app: no one owns the name,
/// and the bus can't start one, or the app has no such object or method.
fn refused(error: &zbus::Error) -> bool {
  const REFUSALS: [&str; 4] = [
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
    "org.freedesktop.DBus.Error.UnknownObject",
    "org.freedesktop.DBus.Error.UnknownMethod",
  ];
  match error {
    zbus::Error::MethodError(name, _, _) => REFUSALS.contains(&name.as_str()),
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
