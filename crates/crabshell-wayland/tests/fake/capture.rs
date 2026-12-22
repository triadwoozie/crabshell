//! Logs which ext toplevel handle a capture names.

use wayland_protocols::ext::foreign_toplevel_list::v1::server::{
  ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
  ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
};
use wayland_protocols::ext::image_capture_source::v1::server::{
  ext_foreign_toplevel_image_capture_source_manager_v1::{
    self as capture_source, ExtForeignToplevelImageCaptureSourceManagerV1,
  },
  ext_image_capture_source_v1::ExtImageCaptureSourceV1,
  ext_output_image_capture_source_manager_v1::{
    self as output_capture_source, ExtOutputImageCaptureSourceManagerV1,
  },
};
use wayland_protocols::ext::image_copy_capture::v1::server::{
  ext_image_copy_capture_manager_v1::{self as capture_manager, ExtImageCopyCaptureManagerV1},
  ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
};
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};

use super::State;

pub(super) fn globals(handle: &DisplayHandle) {
  handle.create_global::<State, ExtForeignToplevelListV1, ()>(1, ());
  handle.create_global::<State, ExtForeignToplevelImageCaptureSourceManagerV1, ()>(1, ());
  handle.create_global::<State, ExtOutputImageCaptureSourceManagerV1, ()>(1, ());
  handle.create_global::<State, ExtImageCopyCaptureManagerV1, ()>(1, ());
}

plain_global!(
  ExtForeignToplevelImageCaptureSourceManagerV1,
  ExtOutputImageCaptureSourceManagerV1,
  ExtImageCopyCaptureManagerV1
);

impl GlobalDispatch<ExtForeignToplevelListV1, ()> for State {
  fn bind(
    _: &mut State,
    handle: &DisplayHandle,
    client: &Client,
    list: New<ExtForeignToplevelListV1>,
    _: &(),
    init: &mut DataInit<'_, State>,
  ) {
    let list = init.init(list, ());
    for id in ["a", "b"] {
      let toplevel = client
        .create_resource::<ExtForeignToplevelHandleV1, _, State>(handle, 1, id)
        .expect("an ext toplevel");
      list.toplevel(&toplevel);
      toplevel.identifier(id.into());
      toplevel.app_id("foot".into());
      toplevel.title("terminal".into());
      toplevel.done();
    }
  }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtForeignToplevelImageCaptureSourceManagerV1,
    request: capture_source::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let capture_source::Request::CreateSource {
      source,
      toplevel_handle,
    } = request
    {
      let id = toplevel_handle
        .data::<&'static str>()
        .expect("the capture ID");
      state.log(format!("capture {id}"));
      init.init(source, ());
    }
  }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for State {
  fn request(
    _: &mut State,
    _: &Client,
    _: &ExtImageCopyCaptureManagerV1,
    request: capture_manager::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let capture_manager::Request::CreateSession { session, .. } = request {
      init.init(session, ());
    }
  }
}

macro_rules! discard {
  ($($resource:ty => $data:ty),*) => {$(
    impl Dispatch<$resource, $data> for State {
      fn request(
        _: &mut State,
        _: &Client,
        _: &$resource,
        _: <$resource as Resource>::Request,
        _: &$data,
        _: &DisplayHandle,
        _: &mut DataInit<'_, State>,
      ) {}
    }
  )*};
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for State {
  fn request(
    state: &mut State,
    _: &Client,
    _: &ExtOutputImageCaptureSourceManagerV1,
    request: output_capture_source::Request,
    _: &(),
    _: &DisplayHandle,
    init: &mut DataInit<'_, State>,
  ) {
    if let output_capture_source::Request::CreateSource { source, output } = request {
      if let Some(index) = output.data::<usize>() {
        state.log(format!("capture output {index}"));
      }
      init.init(source, ());
    }
  }
}

discard!(
  ExtForeignToplevelListV1 => (),
  ExtForeignToplevelHandleV1 => &'static str,
  ExtImageCaptureSourceV1 => (),
  ExtImageCopyCaptureSessionV1 => ()
);
