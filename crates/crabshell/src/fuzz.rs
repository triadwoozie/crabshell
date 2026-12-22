//! What the targets in `fuzz/` call, and the test that runs their seeds.
//! Built only for tests and under cargo-fuzz's `--cfg fuzzing`.

use std::panic::Location;
use std::rc::Rc;

use crabshell_reactive::Runtime;
use crabshell_ui::Cx;

use crate::Calculation;
use crate::ipc::{Ipc, reply};

/// Whether `data` is math the calculator evaluates.
pub fn calc(data: &[u8]) -> bool {
  std::str::from_utf8(data).is_ok_and(|query| Calculation::parse(query).is_some())
}

/// Whether `data` is an IPC request answered without an error by a shell
/// whose one handler, `echo args`, gives its arguments back.
pub fn ipc(data: &[u8]) -> bool {
  thread_local! {
    static IPC: Rc<Ipc<()>> = {
      let event_loop = calloop::EventLoop::try_new().expect("a loop");
      let ipc = Ipc::new(&event_loop.handle(), None);
      let cx = Cx::new(Runtime::current().new_owner());
      let echo = Box::new(|args: &[String]| Ok(args.join(" ")));
      ipc.register(&cx, "echo", "args", echo, Location::caller());
      ipc
    };
  }
  let answer = IPC.with(|ipc| ipc.answer(data));
  let accepted = answer.is_ok();
  let line = reply(answer);
  assert_eq!(
    line.iter().position(|&byte| byte == b'\n'),
    Some(line.len() - 1)
  );
  accepted
}

#[cfg(test)]
#[path = "../../../fuzz/seeds.rs"]
mod seeds;

#[test]
fn calc_seeds() {
  seeds::check("calc", calc);
}

#[test]
fn ipc_seeds() {
  seeds::check("ipc", ipc);
}
