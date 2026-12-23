//! Windows to capture. A capture names a window by its handle from
//! `ext-foreign-toplevel-list-v1`, while [`Toplevel`](crate::Toplevel) ids
//! come from `wlr-foreign-toplevel-management`, so each ext handle is
//! paired with the wlr window at the same address on Hyprland, and of the
//! same app id and title elsewhere. An exact ext identifier can name the
//! handle without pairing.

use smithay_client_toolkit::reexports::client::{
  Connection, Dispatch, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
  ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
  ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;

use crate::foreign_toplevels::{cut, window_address};
use crate::hyprland::toplevel_mapping::hyprland_toplevel_window_mapping_handle_v1::{
  self, HyprlandToplevelWindowMappingHandleV1,
};
use crate::platform::Platform;

/// The most ext handles kept, as for wlr toplevels.
const MAX_HANDLES: usize = 1024;

/// The ext handles, once a view of a window asked.
#[derive(Default)]
pub(crate) struct ExtToplevels {
  /// Whether a view asked, so the protocols are bound once at most.
  asked: bool,
  list: Option<ExtForeignToplevelListV1>,
  pub(crate) sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
  /// In the order the compositor announced them.
  handles: Vec<Handle>,
  /// Whether handles past the cap were logged.
  warned: bool,
}

/// An ext handle, destroyed when dropped.
struct Handle {
  proxy: ExtForeignToplevelHandleV1,
  identifier: Option<String>,
  /// The app id and title since the last `done`.
  pending: (String, String),
  /// As of the last `done`; `None` before the first.
  current: Option<(String, String)>,
  /// Whether Hyprland was asked for its address and hasn't answered.
  mapping: bool,
  /// The window's address on Hyprland, as its IPC writes it.
  address: Option<String>,
  /// The wlr toplevel's id, once paired.
  paired: Option<u64>,
}

impl Drop for Handle {
  fn drop(&mut self) {
    self.proxy.destroy();
  }
}

/// What tells a window from the others.
#[derive(Clone, Copy)]
pub(crate) struct Named<'a> {
  /// Its address on Hyprland.
  pub(crate) address: Option<&'a str>,
  /// Its app id and title, which several windows may have.
  pub(crate) names: (&'a str, &'a str),
}

impl Named<'_> {
  /// Whether the two are the same window by address, or `None` when either
  /// has none.
  fn same_address(self, other: Named) -> Option<bool> {
    Some(self.address? == other.address?)
  }
}

/// Pairs each unpaired ext handle, oldest first, with the oldest wlr
/// toplevel no handle has that is at its address, or without addresses of
/// the same app id and title. `ext` holds each listed handle and its pair;
/// `wlr` each listed toplevel and its id, oldest first.
///
/// Without Hyprland's addresses nothing in the protocols ties the two, so
/// two windows with the same app id and title may swap.
pub(crate) fn pair(mut ext: Vec<(Named, &mut Option<u64>)>, wlr: &[(u64, Named)]) {
  // A partner gone from the wlr list, or that turns out to be another
  // window, frees its handle to pair again.
  for (ours, paired) in &mut ext {
    let holds = |id| {
      let partner = wlr.iter().find(|(theirs, _)| *theirs == id);
      partner.is_some_and(|(_, theirs)| ours.same_address(*theirs) != Some(false))
    };
    if paired.is_some_and(|id| !holds(id)) {
      **paired = None;
    }
  }
  let mut taken: Vec<u64> = ext.iter().filter_map(|(_, paired)| **paired).collect();
  for (ours, paired) in ext.iter_mut().filter(|(_, paired)| paired.is_none()) {
    let partner = wlr.iter().find(|(id, theirs)| {
      let same = ours.same_address(*theirs);
      same.unwrap_or(ours.names == theirs.names) && !taken.contains(id)
    });
    if let Some(&(id, _)) = partner {
      **paired = Some(id);
      taken.push(id);
    }
  }
}

impl Platform {
  /// The ext handle of wlr toplevel `id`, to capture it. The first call
  /// binds `ext_foreign_toplevel_list_v1` and the toplevel capture source
  /// manager. `None` while no handle is paired with it.
  pub(crate) fn toplevel_handle(&mut self, id: u64) -> Option<ExtForeignToplevelHandleV1> {
    self.pair_toplevels();
    let mut handles = self.captures.toplevels.handles.iter();
    let handle = handles.find(|handle| handle.paired == Some(id))?;
    Some(handle.proxy.clone())
  }

  pub(crate) fn toplevel_handle_by_identifier(
    &mut self,
    identifier: &str,
  ) -> Option<ExtForeignToplevelHandleV1> {
    // Its pair tells which output it is on.
    self.pair_toplevels();
    let handle = self.captures.toplevels.handles.iter().find(|handle| {
      handle.current.is_some() && handle.identifier.as_deref() == Some(identifier)
    })?;
    Some(handle.proxy.clone())
  }

  /// How many pixels a side a captured window has for each logical one.
  /// Hyprland and niri draw it at the scale of the output it is on, or the
  /// largest one's while that isn't known; wlroots and COSMIC draw it in
  /// logical pixels wherever it is.
  pub(crate) fn captured_scale(&self, handle: &ExtForeignToplevelHandleV1) -> f64 {
    let mut mapping = self
      .registry
      .globals_by_interface("hyprland_toplevel_mapping_manager_v1");
    // No niri before its first release that captures windows gets here.
    let niri = std::env::var_os("NIRI_SOCKET").is_some_and(|path| !path.is_empty());
    if mapping.next().is_none() && !niri {
      return 1.0;
    }
    let mut handles = self.captures.toplevels.handles.iter();
    let paired = handles.find(|ours| ours.proxy == *handle);
    let id = paired.and_then(|ours| ours.paired);
    let outputs = id.map_or(&[][..], |id| self.foreign.outputs(id));
    let known = self.known.iter();
    let scales = known
      .filter(|(output, _)| outputs.contains(output))
      .map(|(_, info)| info.fractional_scale);
    scales
      .reduce(f64::max)
      .unwrap_or_else(|| self.largest_scale())
  }

  /// Pairs the ext handles with the wlr toplevels, once Hyprland, if it is
  /// that, said each one's address.
  fn pair_toplevels(&mut self) {
    self.bind_toplevel_sources();
    let wlr: Vec<(u64, Named)> = self.foreign.named().collect();
    let handles = self.captures.toplevels.handles.iter_mut();
    let ext = handles.filter(|handle| !handle.mapping);
    let ext = ext.filter_map(|handle| {
      let (app_id, title) = handle.current.as_ref()?;
      let named = Named {
        address: handle.address.as_deref(),
        names: (app_id, title),
      };
      Some((named, &mut handle.paired))
    });
    pair(ext.collect(), &wlr);
  }

  fn bind_toplevel_sources(&mut self) {
    if std::mem::replace(&mut self.captures.toplevels.asked, true) {
      return;
    }
    // Before the handles, so each can be mapped as it comes.
    self.bind_mapping();
    let ext = &mut self.captures.toplevels;
    ext.list = self.registry.bind_one(&self.qh, 1..=1, ()).ok();
    ext.sources = self.registry.bind_one(&self.qh, 1..=1, ()).ok();
    if ext.list.is_none() || ext.sources.is_none() {
      tracing::warn!(
        "the compositor lacks ext-foreign-toplevel-list or \
         ext-foreign-toplevel-image-capture-source, so views of windows show nothing"
      );
    }
  }
}

delegate_noop!(Platform: ExtForeignToplevelImageCaptureSourceManagerV1);

impl Dispatch<ExtForeignToplevelListV1, ()> for Platform {
  fn event(
    platform: &mut Platform,
    _: &ExtForeignToplevelListV1,
    event: ext_foreign_toplevel_list_v1::Event,
    _: &(),
    _: &Connection,
    qh: &QueueHandle<Platform>,
  ) {
    let ext = &mut platform.captures.toplevels;
    match event {
      ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
        if ext.handles.len() >= MAX_HANDLES {
          if !std::mem::replace(&mut ext.warned, true) {
            tracing::warn!("more than {MAX_HANDLES} windows; the rest can't be captured");
          }
          toplevel.destroy();
          return;
        }
        let mapping = platform.foreign.mapping.as_ref();
        if let Some(mapping) = mapping {
          mapping.get_window_for_toplevel(&toplevel, qh, toplevel.clone());
        }
        ext.handles.push(Handle {
          mapping: mapping.is_some(),
          address: None,
          proxy: toplevel,
          identifier: None,
          pending: Default::default(),
          current: None,
          paired: None,
        });
      }
      ext_foreign_toplevel_list_v1::Event::Finished => {
        tracing::info!("the compositor stopped listing windows to capture");
        ext.handles.clear();
      }
      _ => {}
    }
  }

  event_created_child!(Platform, ExtForeignToplevelListV1, [
    ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
  ]);
}

impl Dispatch<HyprlandToplevelWindowMappingHandleV1, ExtForeignToplevelHandleV1> for Platform {
  fn event(
    platform: &mut Platform,
    proxy: &HyprlandToplevelWindowMappingHandleV1,
    event: hyprland_toplevel_window_mapping_handle_v1::Event,
    toplevel: &ExtForeignToplevelHandleV1,
    _: &Connection,
    _: &QueueHandle<Platform>,
  ) {
    proxy.destroy();
    let handles = &mut platform.captures.toplevels.handles;
    // One that closed meanwhile isn't here.
    if let Some(handle) = handles.iter_mut().find(|handle| handle.proxy == *toplevel) {
      handle.mapping = false;
      handle.address = window_address(&event);
    }
  }
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Platform {
  fn event(
    platform: &mut Platform,
    proxy: &ExtForeignToplevelHandleV1,
    event: ext_foreign_toplevel_handle_v1::Event,
    _: &(),
    _: &Connection,
    _: &QueueHandle<Platform>,
  ) {
    use ext_foreign_toplevel_handle_v1::Event;
    let handles = &mut platform.captures.toplevels.handles;
    // A handle past the cap was destroyed, and isn't here.
    let Some(index) = handles.iter().position(|ours| ours.proxy == *proxy) else {
      return;
    };
    let handle = &mut handles[index];
    match event {
      Event::AppId { app_id } => handle.pending.0 = cut(app_id),
      Event::Title { title } => handle.pending.1 = cut(title),
      Event::Identifier { identifier } => {
        if handle.current.is_none()
          && handle.identifier.is_none()
          && (1..=32).contains(&identifier.len())
          && identifier.bytes().all(|byte| (b' '..=b'~').contains(&byte))
        {
          handle.identifier = Some(identifier);
        } else {
          tracing::warn!("the compositor sent an invalid toplevel identifier");
        }
      }
      Event::Done => handle.current = Some(handle.pending.clone()),
      Event::Closed => {
        handles.remove(index);
      }
      _ => {}
    }
  }
}
