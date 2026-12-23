//! Sequences: [`Step`]s played one after another on the animation clock.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crabshell_reactive::{Owner, Signal, untrack};

use super::clock::{
  Activity, Busy, cancel_play, preserve_last_tick, rest, start_tagged, start_time,
};
use super::{Animate, Animation, Transition, guarded, set_changed};
use crate::cx::Cx;
use crate::prop::{IntoProp, Prop, PropKind};

/// One step of a [`Cx::sequence`]: a move to a value over a
/// [`Transition`], or a hold that keeps the value for a while. Steps are
/// built in `const`s, so a config keeps a whole sequence in a `const`
/// array.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step<T> {
  to: Option<T>,
  transition: Transition,
}

impl<T> Step<T> {
  /// A move from wherever the value is to `value`, over `transition`,
  /// after its delay.
  pub const fn to(value: T, transition: Transition) -> Step<T> {
    Step {
      to: Some(value),
      transition,
    }
  }

  /// A pause of `ms` milliseconds that keeps the value where it is, as
  /// Qt's `PauseAnimation`.
  pub const fn hold(ms: u32) -> Step<T> {
    Step {
      to: None,
      transition: Transition::new(0).delay(ms),
    }
  }

  /// When it starts to move and when it ends, in microseconds after it
  /// begins. A hold never moves, so both are its end.
  fn times(&self) -> (u64, u64) {
    let moves = u64::from(self.transition.delay) * 1000;
    let length = u64::try_from(self.transition.duration().as_micros()).unwrap_or(u64::MAX);
    (moves, moves.saturating_add(length))
  }
}

impl<T: Animate> IntoProp<Vec<Step<T>>> for Vec<Step<T>> {
  fn into_prop(self) -> Prop<Vec<Step<T>>> {
    Prop(PropKind::Value(self))
  }
}

/// A fixed array of steps, such as a `const` sequence.
impl<T: Animate, const N: usize> IntoProp<Vec<Step<T>>> for [Step<T>; N] {
  fn into_prop(self) -> Prop<Vec<Step<T>>> {
    Prop(PropKind::Value(self.into()))
  }
}

/// Where a play of a sequence is at a time.
enum Spot<T> {
  /// Moving, here, needing no tick until the time given, in microseconds,
  /// when it holds a step of [`Easing::Steps`] or caps its frames.
  Moving(T, Option<u64>),
  /// Holding here until the time given, in microseconds, when the value
  /// next changes.
  Holding(T, u64),
  /// Past its last step, here.
  Ended(T),
}

/// Where a play of `steps`, begun with the value at `from`, is `at`
/// microseconds in.
fn spot<T: Animate>(steps: &[Step<T>], from: &T, at: u64) -> Spot<T> {
  let mut from = from.clone();
  let mut begins = 0;
  for (i, step) in steps.iter().enumerate() {
    let (moves, ends) = step.times();
    if at < begins + moves {
      // A pause goes on through the holds and delays right after it.
      let mut until = begins + moves;
      if step.to.is_none() {
        for next in &steps[i + 1..] {
          until += next.times().0;
          if next.to.is_some() {
            break;
          }
        }
      }
      return Spot::Holding(from, until);
    }
    if let Some(to) = &step.to {
      if at < begins + ends {
        let t = (at - begins - moves) as f32 / (ends - moves) as f32;
        let value = from.lerp(to, step.transition.ease(t));
        let rest = step.transition.rest_for(t, true);
        let until = rest.map(|rest| at + u64::try_from(rest.as_micros()).unwrap_or(u64::MAX));
        return Spot::Moving(value, until);
      }
      from = to.clone();
    }
    begins += ends;
  }
  Spot::Ended(from)
}

impl Cx {
  /// A value that plays `steps` one after another each time `trigger`'s
  /// value changes, as Qt's `SequentialAnimation`: a shake on a wrong
  /// password, bumped by a counter, or a pause and then a slide. It starts
  /// at `initial`, and `trigger`'s first value plays nothing. Each step
  /// moves from wherever the value is, so a new trigger mid-play starts
  /// over from there, and once played the value rests at the last step's
  /// target. `steps` is a value or a closure, read untracked as each play
  /// starts; an empty list plays nothing. The steps at the start that take
  /// no time, 0 ms with no delay, land in the flush where `trigger`
  /// changes, so the same turn's layout and draw already show the value
  /// they leave and the next step moves from there; a play of no time at
  /// all ends in that flush, and the clock never runs.
  ///
  /// The [`Animation`]'s `running()` is true from the trigger until the
  /// last step ends, holds included, so an effect on it runs what comes
  /// after. A hold, or a delay, takes the value off the animation clock:
  /// the loop sleeps until it ends instead of waking each frame. A panic in
  /// `trigger` is logged with this call's place and stops the sequence
  /// where it is for good; one in `steps` or a config's own `lerp`,
  /// `clone` or `PartialEq` stops that play.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Easing, Step, Transition};
  ///
  /// const SHAKE: [Step<f32>; 3] = [
  ///     Step::to(-14.0, Transition::new(70).easing(Easing::OutQuad)),
  ///     Step::to(12.0, Transition::new(90).easing(Easing::InOutQuad)),
  ///     Step::to(0.0, Transition::new(95).easing(Easing::OutQuad)),
  /// ];
  ///
  /// fn pill(cx: &Cx) {
  ///     let wrong = cx.signal(0_u32); // bumped on each wrong password
  ///     let shake = cx.sequence(0.0, move || wrong.get(), SHAKE);
  ///     // Read `shake.value().get()` in a binding, such as a translate.
  /// }
  /// ```
  #[track_caller]
  pub fn sequence<T: Animate, K: PartialEq + 'static>(
    &self,
    initial: T,
    mut trigger: impl FnMut() -> K + 'static,
    steps: impl IntoProp<Vec<Step<T>>>,
  ) -> Animation<T> {
    let player = self.player("cx.sequence", initial, steps, false);
    let mut last = None;
    let mut broken = false;
    let animation = player.animation();
    self.effect(move || {
      if broken {
        return;
      }
      let Some(now) = guarded(&player.label, &mut trigger) else {
        broken = true;
        player.stop();
        return;
      };
      if last.as_ref().is_some_and(|last| *last != now) {
        player.play(false);
      }
      last = Some(now);
    });
    animation
  }

  /// A value that plays `steps` once, starting as soon as it is made: an
  /// entrance that plays each time its widget is built, such as a card
  /// that waits its turn with a [`Step::hold`] and then fades in. It
  /// starts at `initial`, and once played it rests at the last step's
  /// target. `steps` is a value or a closure, read untracked once, now; an
  /// empty list plays nothing. Steps at the start that take no time land
  /// at once, as in [`Cx::sequence`]. Holds sleep off the clock as in
  /// [`Cx::sequence`], and the [`Animation`]'s `running()` is true until
  /// the last step ends. To play again on a change, use
  /// [`Cx::sequence`]. A panic in `steps` or a config's own `lerp` is
  /// logged with this call's place and stops the play.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Easing, Step, Transition};
  ///
  /// const FADE: Transition = Transition::new(200).easing(Easing::OutCubic);
  ///
  /// fn card(cx: &Cx, index: u32) {
  ///     let opacity = cx.sequence_now(0.0, [Step::hold(index * 40), Step::to(1.0, FADE)]);
  ///     // Read `opacity.value().get()` in a binding.
  /// }
  /// ```
  #[track_caller]
  pub fn sequence_now<T: Animate>(
    &self,
    initial: T,
    steps: impl IntoProp<Vec<Step<T>>>,
  ) -> Animation<T> {
    let player = self.player("cx.sequence_now", initial, steps, false);
    player.play(false);
    player.animation()
  }

  /// A value that plays `steps` over and over while `running` gives
  /// `true`, each round with its holds, as a `SequentialAnimation` with
  /// infinite loops: a pulse while something loads. It starts at
  /// `initial`; round 0 moves from where the value is, and each later
  /// round from the last step's target. When `running` turns `false`, the
  /// round it is in runs to its end and the value rests at the last step's
  /// target; `true` again before then keeps it going, and after it starts
  /// again at round 0. Round 0's steps at the start that take no time land
  /// in the flush where `running` turns `true`, as in [`Cx::sequence`]; a
  /// later round's land at its first tick. A round of no time plays once,
  /// in that flush. Holds sleep off the clock as in [`Cx::sequence`]. A
  /// panic in `running` is logged with
  /// this call's place and ends it after its round.
  ///
  /// ```
  /// use crabshell_ui::{Cx, Easing, Step, Transition};
  ///
  /// const SINE: Transition = Transition::new(1100).easing(Easing::InOutSine);
  ///
  /// fn tile(cx: &Cx, index: u32) {
  ///     let loading = cx.signal(true);
  ///     let steps = [Step::hold(index * 140), Step::to(0.4, SINE), Step::to(1.0, SINE)];
  ///     let opacity = cx.sequence_loop(1.0, move || loading.get(), steps);
  /// }
  /// ```
  #[track_caller]
  pub fn sequence_loop<T: Animate>(
    &self,
    initial: T,
    mut running: impl FnMut() -> bool + 'static,
    steps: impl IntoProp<Vec<Step<T>>>,
  ) -> Animation<T> {
    let player = self.player("cx.sequence_loop", initial, steps, true);
    let mut broken = false;
    let animation = player.animation();
    self.effect(move || {
      let on = !broken
        && guarded(&player.label, &mut running).unwrap_or_else(|| {
          broken = true;
          false
        });
      player.wanted.set(on);
      if on && untrack(|| player.running.try_get()) == Some(false) {
        player.play(true);
      }
    });
    animation
  }

  /// The state [`Cx::sequence`], [`Cx::sequence_now`] and
  /// [`Cx::sequence_loop`] share, logged as
  /// `what` at the caller's place.
  #[track_caller]
  fn player<T: Animate>(
    &self,
    what: &str,
    initial: T,
    steps: impl IntoProp<Vec<Step<T>>>,
    looping: bool,
  ) -> Rc<Player<T>> {
    let player = Rc::new(Player {
      label: format!("{what} at {}", std::panic::Location::caller()).into(),
      steps: steps.into_prop().shared(),
      value: self.signal(initial),
      running: self.signal(false),
      jumps: self.signal(0),
      generation: Rc::new(Cell::new(0)),
      wanted: Rc::new(Cell::new(false)),
      owner: self.owner(),
      activity: self.activity.clone(),
    });
    let jumper = Rc::clone(&player);
    let mut seen = 0;
    self.effect(move || {
      let jumped = jumper.jumps.get();
      if std::mem::replace(&mut seen, jumped) != jumped {
        jumper.land(looping);
      }
    });
    player
  }
}

/// A sequence's value, its steps, and the play on the clock.
struct Player<T: 'static> {
  label: Rc<str>,
  steps: Rc<dyn Fn() -> Vec<Step<T>>>,
  value: Signal<T>,
  running: Signal<bool>,
  /// Bumped by [`Animation::jump`].
  jumps: Signal<u64>,
  /// Bumped by each new play, so the one it replaces stops.
  generation: Rc<Cell<u64>>,
  /// What a loop's `running` last gave.
  wanted: Rc<Cell<bool>>,
  owner: Owner,
  activity: Option<Rc<Activity>>,
}

impl<T: Animate> Player<T> {
  fn animation(&self) -> Animation<T> {
    Animation {
      value: self.value.read_only(),
      running: self.running.read_only(),
      jumps: self.jumps,
    }
  }

  /// Stops the play on the clock where it is.
  fn stop(&self) {
    cancel_play(&self.generation);
    set_changed(self.running, false);
  }

  /// Stops the play and lands on the last step's target; a loop still
  /// wanted plays on from there.
  fn land(&self, looping: bool) {
    let started = start_time();
    self.stop();
    // The steps and the clone are a config's own.
    guarded(&self.label, || {
      let last = untrack(&*self.steps)
        .into_iter()
        .rev()
        .find_map(|step| step.to);
      if let Some(last) = last {
        set_changed(self.value, last);
      }
    });
    if looping && self.wanted.get() {
      self.play_from(true, started);
    }
  }

  /// Starts a play of the steps from where the value is, looping while
  /// `wanted` if `looping`.
  fn play(&self, looping: bool) {
    self.play_from(looping, start_time());
  }

  /// Starts a play counting from `started`, captured before canceling any
  /// previous play so a replacement still moves on the next tick.
  fn play_from(&self, looping: bool, mut started: Option<Instant>) {
    self.stop();
    let label = Rc::clone(&self.label);
    // Read as each play starts, so a binding can pick the steps; the
    // clones are a config's own.
    let Some((steps, origin, last)) = guarded(&label, || {
      let steps = untrack(&*self.steps);
      let origin = untrack(|| self.value.try_get())?;
      let last = steps.iter().rev().find_map(|step| step.to.clone());
      let last = last.unwrap_or_else(|| origin.clone());
      // The steps that take no time land in this flush, so a layout or
      // draw in this turn already sees them; the clock's first tick, a
      // frame later, would show the old value once.
      let leading = steps
        .iter()
        .take_while(|step| step.transition.is_instant())
        .filter_map(|step| step.to.clone())
        .last();
      if let Some(leading) = leading {
        set_changed(self.value, leading);
      }
      Some((steps, origin, last))
    })
    .flatten() else {
      return;
    };
    let length: u64 = steps.iter().map(|step| step.times().1).sum();
    // A play of no time has ended already, with nothing for the clock.
    if length == 0 {
      return;
    }
    set_changed(self.running, true);
    preserve_last_tick(started);
    let current = self.generation.get();
    let (generation, wanted) = (Rc::clone(&self.generation), Rc::clone(&self.wanted));
    let (value, running, owner) = (self.value, self.running, self.owner);
    let step_label = Rc::clone(&label);
    let mut round = 0;
    let tag = (Rc::clone(&generation), current);
    start_tagged(
      label,
      self.activity.as_ref().map(Busy::new),
      Some(tag),
      Box::new(move |now| {
        if generation.get() != current {
          return false;
        }
        let begun = *started.get_or_insert(now);
        let at = now.saturating_duration_since(begun).as_micros();
        let at = u64::try_from(at).unwrap_or(u64::MAX);
        let (now_round, within) = if looping {
          (at / length, at % length)
        } else {
          (0, at)
        };
        let ended = now_round > round && !wanted.get();
        round = now_round;
        let spot = guarded(&step_label, || {
          if ended {
            return Spot::Ended(last.clone());
          }
          spot(&steps, if round == 0 { &origin } else { &last }, within)
        });
        let (next, sleep) = match spot {
          Some(Spot::Moving(next, until)) => (next, until.map(|until| round * length + until)),
          Some(Spot::Holding(next, until)) => (next, Some(round * length + until)),
          Some(Spot::Ended(next)) => {
            // A config's own `PartialEq` runs in the write.
            guarded(&step_label, || set_changed(value, next));
            running.try_set(false);
            return false;
          }
          // A panicking `lerp` ends the play with `running` false, so
          // whatever waits on it runs.
          None => {
            running.try_set(false);
            return false;
          }
        };
        // A value whose owner is gone stops its sequence.
        if untrack(|| value.try_with(|_| ())).is_none() {
          return false;
        }
        if guarded(&step_label, || set_changed(value, next)).is_none() {
          running.try_set(false);
          return false;
        }
        let play = Some((Rc::clone(&generation), current));
        let until = sleep.map(|until| begun + Duration::from_micros(until));
        rest(until, now, Some(owner), play);
        true
      }),
    );
  }
}
