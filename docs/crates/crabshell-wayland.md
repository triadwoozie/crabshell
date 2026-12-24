# `crabshell-wayland` settled rules

Rules settled while building `crabshell-wayland`, split out from [docs/design.md](../design.md#wayland-platform).

## Find a rule by topic

- [Output lifecycle and closed windows](#output-lifecycle), [output metadata](#output-metadata) and [work areas](#work-areas).
- [Fractional scale and buffer sizes](#buffer-scale).
- [Required compositor version](#required-protocols) and [feature protocol table](../site/docs/compositors.html#protocols).
- [Frame callbacks and the fallback timer](#frame-callbacks).
- [Per-window renderer selection and GPU lifetime](#window-renderer).

## Rule history

Changes for 1.3

- Check capture protocols from registry globals without opening a session. Missing protocols finish shared requests with `Unsupported` and trigger a draw pass before sleep. A missing source waits for announcement. A stopped session reports `Closed`, and exhausted retries or rejected buffers report `Failed`.

Rules settled while building `crabshell-wayland` (Phase 2, step 3):

- A side of 0 needs anchors on both edges across it, as layer-shell requires. Otherwise the window is refused and logged once with its path, and the other windows keep running. A settings change that breaks the rule keeps the last valid settings.
- <a id="required-protocols"></a>`wl_compositor` must be version 4 or later, for `damage_buffer`.
- <a id="buffer-scale"></a>Buffer size is logical × scale rounded halfway away from zero, computed in 120ths and capped at 16384 px.
- The first frame is drawn at the output's whole scale until the compositor sends a preferred fractional scale. A pure scale change repaints whole without a new layout, since layout is in logical pixels. A mode change arrives as a configure and lays out again.
- Each turn of the loop tells every window with a surface its scale before the flush, so `cx.scale()` holds the scale of the first frame by the time it is drawn, and a turn that changes no scale writes nothing.
- A configure side of 0 takes the requested size for that side. If both are 0, the configure is ignored and logged.
- Each window has its own `SlotPool` with up to three buffers, and reuses the free buffer drawn most recently.
- A failed draw or attach resets the window's damage history and asks for a redraw, so the next frame repaints whole.
- <a id="output-lifecycle"></a>Windows are dropped by the output object they were shown on, then `Event::OutputRemoved` is sent. A window whose output isn't announced yet waits, and logs that once. While two outputs share a name, as when one is announced again before the old one's removal, a new panel or output capture takes the newest, and a panel without a surface stays when the old one goes.
- `Event::WindowClosed` is sent after the compositor's `closed`. A panic in the `on_event` listener is logged, and the listener is kept.
- After a layout, the cursor shape is sent again for any pointer over that window if it changed. Without `wp_cursor_shape_v1`, the cursor is never set.
- Buttons other than left, right and middle were ignored until Phase 15, and so was horizontal scroll. A whole scroll notch counts as 120. Since Phase 15 one scroll frame becomes one `Wheel`, and its `stop` drops a partial scroll step.
- `crabshell-wayland` depends on `crabshell-reactive` directly, for `Runtime::flush`. `wayland-protocols` is pinned at 0.32.13 with the client, staging and unstable features, the same copy sctk uses.
- Invalidation: a node that draws nothing itself (no background, border, text or icon) adds no damage when it moves or resizes. The window always counts as drawing. A paint change counts a node as drawing until its next layout.

Rules settled while building `crabshell-wayland` (Phase 4, step 4):

- `xdg_wm_base` is required, bound at up to version 6.
- Popups are taken after the flush and shown in the same loop iteration, laid out first so their size is known. A popup is created once its opener has committed a frame: through `get_popup` on a panel's layer surface, or as the child of another popup.
- A popup goes below its widget in a bar along the top or bottom, and beside it in a vertical bar or another popup. It flips and slides on both axes to stay on the output.
- The anchor rectangle is the widget's rectangle in whole pixels, at least 1×1, clamped inside the parent.
- A popup grabs the pointer only if its opener is a panel or grabbed too, since xdg-shell forbids a grab under a popup that didn't grab.
- Only one popup chain is open at a time: opening a popup closes every popup that isn't its opener or one of its openers. Popups are destroyed topmost first.
- `popup_done`, `close_popup`, or the opening widget going away drops a popup and the popups it opened.
- A popup whose content changes size sends the new size with `reposition` once it is mapped.
- `Platform::windows()` and `remove_window` cover popups. `WindowInfo::position` is a popup's place relative to its opener.

Rules settled while building `crabshell-wayland` (Phase 7):

- On-demand keyboard focus needs layer-shell version 4; before it, a window asking for it takes no keys instead of all of them. A namespace or app id the protocol can't carry, over 4,000 bytes or holding a NUL byte, is replaced with the default. A title is cut, and a clipboard type is left out.
- A mask is cut to the surface's size and sent before the commit that applies it, again whenever the size changes.
- sctk repeats a held key with a calloop timer that exists only while the key is down. Text typed is printable only. Shortcuts in another script go by the US letter at that key, so Ctrl+C copies with a Hebrew layout.
- Sway gives an exclusive layer surface the keyboard only if a keyboard exists when it maps, so the tests' virtual keyboard comes first. A virtual keyboard sends its own modifiers.
- sctk tells `new_seat` only about seats that come later, so the seats at startup get their text input and data device in `Platform::new`.
- A text input is enabled again for each field the focus moves to, told at most 4000 bytes around the caret, and sends only what changed. Sway ignores an input method's commit whose serial isn't its latest `done`.
- The clipboard offers five text types and moves text through pipes the loop watches only while text is moving, reading at most 64 KiB a turn, so a slow program never blocks the shell. A paste reads at most 1 MiB, and an empty one pastes nothing.
- Another program's pipe is made non-blocking and written at once, before the loop watches it, since a regular file takes everything there and epoll refuses to watch one. What doesn't fit waits for room. Past 64 unfinished reads the oldest is dropped with a warning, which bounds what programs that never finish hold without needing a timer. A write that fails for any reason but the reader leaving is logged.
- `XdgShell` is bound with the decoration manager. A floating window asks for server-side decorations, or client-side ones when it has a `title_bar`, starts at scale 1 until the compositor says otherwise, and is told the size it asks for when a configure leaves the size to it. Size limits are capped at 16384 and a maximum below the minimum is raised to it, since either would end the connection. A hidden floating window drops its toplevel and its popups.
- A virtual pointer's clicks never reached a toplevel on headless Sway, so the floating window tests click with `swaymsg seat - cursor`.
- Sway's `seat - cursor move` and `set` warp the cursor without running a drag, so the title bar test presses with `seat - cursor press` and drags with the virtual pointer's motion, which lands within a pixel of where it was sent.

Rules settled while building `crabshell-wayland` (Phase 8):

- In Phase 8, a calloop `Timer` drove the animation clock while something animated, once a frame of the fastest output or at 60 Hz without one. Since 0.9.7, [frame callbacks drive animations](#frame-callbacks). The timer is the fallback.
- Blur binds `ext_background_effect_manager_v1` version 1. A surface gets its effect object the first time it asks, and the region is cut to the surface's size and sent before the commit that applies it, and again when the size changes, as the mask is. Without the protocol, or with the compositor's blur off, a window that asks is logged once per shell and shows unblurred. Blur that turns on later shows from each window's next frame. The region goes out in surface pixels, only once while unchanged even when other settings are sent, and as none when the style drops it. Hyprland 0.57.2 has the protocol; the fake compositor tests it.
- `Stats::drawing` adds up the time spent drawing frames.

Rules settled while building `crabshell-wayland` (Phase 9):

- Idle binds `ext_idle_notifier_v1` and `zwp_idle_inhibit_manager_v1`, both version 1. A watch is a notification on the first seat, so a watch made before any seat exists never fires, and one whose seat goes stays as it was. A panicking callback is logged and the shell goes on.
- A window's idle inhibitor is made once its surface is configured, while its `inhibit_idle` is true, and goes with the surface. Headless Sway honors one on a layer surface.

Rules settled while building `crabshell-wayland` (Phase 10):

- Toplevels bind `zwlr_foreign_toplevel_manager_v1`, versions 1 to 3, at the first `watch_toplevels`, so a shell that never asks hears nothing. Without it, that is logged once and the list stays empty.
- A handle counts at its first `done`, and changes at each later one. The watch hears the whole list once per dispatch that changed something. `closed` drops and destroys a handle and clears it as any other's parent, as the protocol doesn't promise to say; `finished` empties the list for good. Outputs are named from the outputs the platform knows, one not announced yet left out until it is.
- Titles and app ids are cut to 4 KiB at a character; past 1024 toplevels the rest are destroyed and logged once. Activate uses the first seat; fullscreen names no output and needs version 2.
- Headless Sway honors activate, fullscreen and close, ignores maximize and minimize, and never says a window's parent; labwc does all of them, so its tests cover those.
- Screencopy binds its protocols when a shown window first holds a view or a capture first waits for a frame, and the ext toplevel list when a view of a window first does. The views of one source and cursor mode in the shown windows share one session, waiting while the source isn't there, with a buffer of the size and format announced; a format `wl_shm` doesn't take too is never used. If only packed `Bgr888` is available, each frame expands in place to opaque RGBA after release. The next request damages the whole buffer.
- A screencopy frame is cut once, to the least size covering the largest of its views' boxes at the largest scale windows draw at on any output, such as 1.25 rather than `wl_output.scale`'s 2, and the same pixels go to every view. A view that joins a session with a frame shows that frame at once if it covers its box, and otherwise the session starts again. A session ends when no view takes it. Sources past 8192 pixels a side or 24 million pixels are logged and show nothing.
- A session with no live view ends after its frame. While one is live, the next frame is asked for once a window that showed the last one drew it, so frames come no faster than they show and nothing comes while those windows can't draw. A frame the same as before asks again at once, which the compositor answers only when the source changes. A live view that joins a session waiting for its windows to draw asks for the next frame at once, since those windows may be hidden and never draw; the compositor answers once the source changes. A session stops waiting for a window with no view of it. A view whose box outgrows its frame, or a higher scale, starts the session again.
- `buffer_constraints` starts a new session; any other failure is tried again once. A stopped source ends the session and keeps the last frame; an output announced again gets a new session.
- Window views pair an `ext_foreign_toplevel_handle_v1` with the wlr toplevel of the same app id and title, oldest unpaired first, freeing a pair whose wlr toplevel went. On Hyprland, `hyprland_toplevel_mapping_manager_v1` gives the window address of both kinds of handle, so the address decides there, and an ext handle isn't paired until Hyprland answered for it. Elsewhere two windows with the same app id and title may swap; the two protocols share no identifier, so that is the protocols' limit.
- `CaptureSource::ToplevelIdentifier` instead names an ext toplevel directly and waits for its first `done`. It needs no wlr toplevel list. Hyprland 0.57's IPC `stableId` gives the same identifier.

Rules settled while building `crabshell-wayland` (Phase 11):

- The lock binds `ext_session_lock_manager_v1` version 1 at startup. Without it, the first lock logs that once and nothing locks.
- A lock surface is an ordinary window with the path `SessionLock[DP-1]`, made for every output as the session locks and for each output added while locked. Nothing is committed before its first configure. Each configure is acked by the frame drawn at its size, just before that frame commits: the first commit after an ack must match the acked size, and an `after_frame` probe may commit the old one in between. A configure that can't be drawn is never acked. A widget on a lock surface can't open popups; that is logged once per popup.
- The platform checks `locked` after each flush, and flushes again if it locked, unlocked or built surfaces. If `locked` turns false before the compositor answers, the answer decides: `unlock_and_destroy` after `locked`, `destroy` after `finished`. `finished` drops the surfaces and is logged, and the lock asks again only once `locked` turns false and true.
- After `unlock_and_destroy` the signal turns false only when a `wl_display.sync` comes back, so a config that exits on it never leaves the unlock unsent. If the lock was asked for again by then, that sync leaves the signal alone and the new lock's answer sets it.
- A lock whose context goes while it holds the session keeps its protocol object, so the session stays locked, and after the shell exits too. A surface builder that panics leaves that output showing only the lock's style, and a `locked` binding that panics is disabled, never read as an unlock.
- On headless Sway, `locked` arrives 3 to 135 ms after the request, a second client is refused with `finished`, and a locker that dies leaves red on every output until another client locks.

Rules settled while building `crabshell-wayland` (Phase 12):

- Workspaces bind `ext_workspace_manager_v1` version 1 at the first `watch_windowsets`, so a shell that never asks hears nothing; without it, that is logged once and the lists stay empty. Changes count at the manager's `done`, and the watch hears both lists once per dispatch that changed one. `removed` destroys a handle at once, and `finished` empties the lists for good. Names and stable ids are cut to 4 KiB at a character; past 1024 windowsets, 256 projections or 16 coordinates the rest is destroyed or left out, each kind logged once. Requests in one loop turn go out with one `commit`; a `create_windowset` name over 4000 bytes or holding a NUL is refused and logged, since Sway ends a connection past 4096 bytes.
- Headless Sway gives each output its own projection, takes activate, assign and create but not deactivate or remove, and sends no ids or coordinates. Headless labwc has one group and activate only.
- A request goes out only when the windowset's or projection's capability says the compositor takes it, since the protocol has the compositor ignore the rest; one left out is logged at debug with its id. A test against the fake compositor checks that deactivate and remove go out with one commit, and only where offered.
- Shortcut inhibitors bind `zwp_keyboard_shortcuts_inhibit_manager_v1` version 1. A window gets one for each seat, a later one too, once configured while `inhibit_shortcuts` is true, and loses them with its surface, or one with its seat. `shortcuts_inhibited` is true while any of them had `active` last, and turns false when the last such one goes. Without the protocol, the first window that asks logs it once.
- The Hyprland protocols' XML sits in `crates/crabshell-wayland/protocols/hyprland` (hyprland-protocols v0.8.0, BSD-3-Clause), and `wayland-scanner` generates their bindings in `hyprland.rs`. Like the code `wayland-protocols` generates, they hold `unsafe` that `forbid(unsafe_code)` doesn't see, which the maintainer accepted; the only published bindings crate is LGPL-3.0.
- Global shortcuts bind `hyprland_global_shortcuts_manager_v1` version 1 at startup. Watches of one app id and name share a registration, destroyed with the last watch, since Hyprland ends the connection on a duplicate. Presses and releases that come in one loop turn are told one at a time, each after the flush that showed the one before, so each shows. Strings with a NUL, or over 4000 bytes together, are refused and logged.
- Focus grabs bind `hyprland_focus_grab_manager_v1` version 1. After the windows draw, each `true` signal's grab holds the mapped surfaces of its windows and their popups, sent as changes and committed. A grab whose signal turned false or went ends before the windows draw, so before the commit that gives the keyboard up: Hyprland never gives it back to a layer surface that dropped it under a grab on a workspace without windows. It also ends when `cleared` comes, which writes `false`. One whose surfaces all went ends and writes `false` too. Without the protocol, the first window that asks logs it once and the signal is left alone.
- No compositor here offers the Hyprland protocols, so their tests cover the missing-protocol path and their logic against fakes. Global shortcuts and the focus grab passed a hand check on Hyprland 0.57.2 on 2026-11-15.

Rules settled while building `crabshell-wayland` (Phase 13):

- <a id="output-metadata"></a>Each output's description, make, model, physical size and transform come from `wl_output`, and its logical place and size from xdg-output, which sctk binds; without xdg-output the logical size is the turned mode over the whole scale. Headless wlroots outputs report make and model as `Unknown` and 0 mm, and Sway's `transform 90` reaches clients as 270.
- `fractional_scale` is the 120th that gives back both logical sides from the turned mode, cut or rounded, nearest the mode's width over the logical width; that estimate when none fits; and the whole scale outside 1/120 to 8, or without `wp_fractional_scale_v1` and `wp_viewporter`. Where two 120ths give the same logical size, as some small modes past scale 2 do, either may be read.
- `Event::OutputChanged` is sent only after a `done` that changed something, as Sway sends `done`s that change nothing.
- A popup configure of another size than asked limits its layout. Each `reposition` carries a new token, and a configure answering an older one leaves the limit alone. Without `xdg_wm_base` version 3 there is no reposition, so a resized popup keeps its first limit.
- A mask is cut to the size after the layout. A floating window's new mask goes before its settings' commit, a popup's asks for a frame. Headless Sway passes a click outside a toplevel's or popup's input region to the surface below it.
- `hyprland_surface_manager_v1` (hyprland-protocols v0.8.0, beside the other two) is bound at versions 1 to 2 the first time a window asks for anything but the defaults, and a surface gets its object then; without it, that is logged once, and version 1 has no visible regions, also logged once. The visible region is in buffer pixels, as the protocol says: grown by a logical pixel each way so curves' soft edges stay inside, cut to whole buffer pixels and to the buffer, and sent again on a new size or scale. An empty region is sent as none, which Hyprland reads as no hint. Hand-checked on Hyprland 0.57.2 at version 2.
- A panel reconfigures layer-shell only when a layer-shell setting changes. A change to its mask, blur, compositor opacity or visible mask alone is sent before the next frame, which commits it, and a floating window commits its toplevel only when its own settings change; a hint that sends nothing commits nothing.

Rules settled while building `crabshell-wayland` (Phase 14):

- One calloop `Timer` serves every config timer. After each flush it is armed at the earliest deadline, moved when that changes and removed when none runs. Deadlines are monotonic, so they pause while the machine sleeps. A hand-driven `EventLoop::dispatch` arms a timer made outside the loop only after its first wait.

Rules settled while building `crabshell-wayland` (Phase 15):

- After the flush, taking popups, closing, creating surfaces, updating toplevels, and the windows' layout and draw run in passes, at most 4 an iteration. A layout that writes `geometry` flushes, and another pass runs while that left a lock change, new popups, a window that wants to close, changed surface settings, or a configured window that needs a layout or can draw its damage now. A window waiting for its frame callback doesn't count, so an animation stays at one pass, and a feedback that never settles stops after the fourth pass and goes on at the next event, never by itself.
- `BTN_SIDE` and `BTN_BACK` are Back, and `BTN_EXTRA` and `BTN_FORWARD` are Forward. One scroll frame becomes one `Wheel` with both axes. Notches come from `axis_value120`, or `discrete` times 120 on older compositors. A frame with no source is `Wheel` when it has notches and `Continuous` otherwise. A frame with nothing in it, or a number that isn't finite, sends nothing.
- Pointer buttons, motion and scrolling and touch carry `wl_pointer`'s and `wl_touch`'s event times to the window; an enter carries none.
- `wp_cursor_shape_v1` sends every shape. On a version 1 device, `DndAsk` falls back to `ContextMenu` and `AllResize` to `Move`. The cursor is checked after every loop turn, and only a change is sent.
- `wl_touch` is bound through sctk when a seat has it. The first finger down is a motion and a left press on its surface, its motions move, its lift releases and leaves, and a cancel leaves without a click. Other fingers are ignored until it lifts. A down or lift sets the serial popups grab with and the held state `start_move` checks. Headless Sway has no virtual touch device, so the fake compositor tests touch.
- A touchscreen's finger goes to `Window::touch_at`, so a view whose `mouse_drag` is off still drags under it.
- Sway keeps sending a held button's motion to its surface outside it, with negative or too-large coordinates. A virtual pointer's finger swipe arrives with source `Finger` and `axis_stop` on both axes.

Rules settled while building `crabshell-wayland` (Phase 16):

- One calloop timer serves the GIFs. After each loop turn it is armed at `Renderer::next_image_frame` and removed when that is `None`; when it fires, it advances the GIFs and repaints each one's box through `Window::repaint_image`.

Rules settled while building `crabshell-wayland` (Phase 17):

- Before a pointer button, the window is told the seat keyboard's modifiers, and they reset when the keyboard leaves the shell. A touch doesn't tell them.
- A text area's text input is enabled with the `Multiline` content hint.

Rules settled while building `crabshell-wayland` (gaps run):

- An activation token is asked for with the seat and serial of the last button press, touch or key press on one of the shell's windows, that window's surface while it is still there, and the app id when there is one. An input more than 10 s old goes with no serial, since it more likely didn't cause the launch and its serial may have left the ring of recent serials the compositor checks. The token object is destroyed once `done` comes. Without the global, nothing is asked and programs start at once.
- `Platform::sync` sends `wl_display.sync` and returns a ticket. `Platform::synced(ticket)` turns true when its `done` arrives, after every event the compositor sent before. It never blocks, and the answer wakes the loop.
- A window that has never committed holds its first frame while its draw waits for pictures being decoded. It commits once they come in, or after 250 ms on a one-shot timer that is in the loop only while the window is held. A lock surface's first commit then locks with its picture, and a wallpaper never shows its background color alone. Later frames and other windows aren't held.

Rules settled while building `crabshell-wayland` (Phase 18):

- `ext_data_control_manager_v1` is bound at the first clipboard watch, with a device on one seat that moves to another when its seat goes. Without it, the clipboard is read only while a shell window has the keyboard, and a set takes the latest input's serial.
- A selection is read once per change: text first, else a PNG or JPEG while images are asked for. Text over 4 MiB and images over 8 MiB are dropped, a new selection drops a read still going, and an offer keeps 64 types but is a secret if any of its types is `x-kde-passwordManagerHint`. A secret is never read.
- `zwp_primary_selection_device_manager_v1` is bound at startup, with a device per seat, and a selection is offered with the serial of the release or key that made it. A new paste from either selection drops one still waiting for its program.
- A drag leaving its window calls `start_drag` with the held button's serial, on a `wl_data_device_manager` of version 3 or later only, and offers `application/x-crabshell-drag` after the text or URI types. Its source goes if its button goes first, which cancels it and lets go of the press.
- A drop reads `text/uri-list` first, at most 1 MiB, skipping blank and `#` lines, else text up to 4 MiB, one drop at a time. The accept follows the targets each loop turn, and an offer is finished only once accepted.

Rules settled while building `crabshell-wayland` (Phase 19):

- Until the shell runs alone, a panel with a positive exclusive zone asks for -1, so it sits over the old shell's bar without moving windows, and no session lock is asked for.

Rules settled while building `crabshell-wayland` (0.9 gap fixes):

- Captures share a session only with the captures that waited when it started, so a capture never gets a frame asked for before its own request, nor waits on a live session's next frame. A capture refreshed while its frame is on the way gets a session of its own. Captures take the source's whole frame and end their session with it. A frame's logical size is its output's logical size; for a window it depends on the compositor. Hyprland draws a captured window at its output's scale (`ScreenshareSession.cpp`, 0.57.2), so there its pixels are divided by the scale of the output its paired wlr toplevel is on, or by the largest output scale while that isn't known, as without a toplevel watch. wlroots (`ext_image_capture_source_v1/scene.c`, 0.20.2) and COSMIC draw it in logical pixels on every output, so elsewhere its pixels are its logical size. niri 26.04 can't capture a window; its development version (`image_copy_capture.rs`) draws at the output's scale, so where `NIRI_SOCKET` is set the pixels are divided as on Hyprland. Two windows of one app id and title pair in order there, so one can take the other's scale.
- Each commit tells the window's screencopy views it drew them, its frame callback that they were presented, and a lost surface that they are off screen.
- Before a panel's layer surface is made, the panel is laid out at the size its settings ask for, with a side left to the compositor taken from the output's logical size, so a size read from the content's geometry is right in the first configure. A height of 0 that the content's geometry fills in is shown once it does.
- After a layout that changes a panel's own width or height, the panel takes that size at once and is laid out again, taking at most 4 new sizes, so 5 layouts. The frame drawn at the new size commits the new settings with it. A configure is a hint: each side the panel last sent as non-zero keeps that size, so a configure answering an older resize can't pull it back, and only a side sent as 0 takes the compositor's size. A size still changing after 5 layouts is logged once with the window's path, "a window's size still changed after 5 layouts", until it settles, and goes on at the next pass.
- A new size, from a configure, a popup's layout or a panel's resize, cuts the masks and the blur region again, and the frame drawn at that size commits them.
- Whenever `image_sources_changed` says an image's status waits, the platform has the renderer load each configured window's waiting images, drawn or not, at the window's scale; unconfigured windows (such as a new popup before its first configure) defer until they configure so no large file decodes at one pixel. After the draws and loads, a status that changed runs the reactive flush and one more layout/draw pass before the loop sleeps, so effects that read it both run and repaint in the iteration that loaded the picture.
- A lock's `refused` signal turns `true` when the compositor sends `finished` (refused, or ended while `locked` is true) or lacks ext-session-lock-v1, only while the config still wants it locked. It turns `false` once `locked` turns false. A lock that takes never writes it.
- `Platform::session_locked()` is `true` while any lock is `Asked` or `Locked` or has an `unlock_and_destroy` `wl_display.sync` still in flight, so the shell never claims unlocked before the compositor processes the unlock.

Rules settled while building `crabshell-wayland` (0.9.7):

- <a id="frame-callbacks"></a>Animations advance at frame callbacks: a dispatch that brought one moves the animation clock to that moment before the flush, so each frame draws the time the compositor asked for it. The animation timer is put off to a frame and a half after each such step and fires only when no callback comes, as for an animation that draws nothing; it leaves the loop when the animations end. This replaces Phase 8's timer that fired once a frame, which drifted against vblank and repeated a frame at each wrap.

Rules settled while building `crabshell-wayland` (0.11):

- `Platform::snapshot` keeps its own CPU `Renderer::new()` as a reference renderer without opening a second GPU device. Since 0.16 each window picks its renderer; see the 0.16 rules.

Rules settled while building `crabshell-wayland` (0.14):

- While a panel the pointer is over is being dragged, the seat's pointer gets a `zwp_relative_pointer_v1`, destroyed when the drag ends, so the protocol costs nothing otherwise. Without the manager, a drag logs once and the panel stays. Each pass tells every window its output's logical size, which keeps a dragged panel inside it.

Rules settled while building `crabshell-wayland` (0.15):

- A floating window fitted to its content is laid out at its asked size before its toplevel is created, so the first commit carries the fitted size and pinned limits that make Sway and Hyprland float it. After a layout that changes its content's size, its surface takes the new size at once, as a popup's does, so the frame drawn then is already that size, and its limits follow on the next pass. A configure's size on a fitted side is read as 0, leaving that side to the window.
- A floating window resized before its first configure only sends its new settings. That configure reads the newest size, and nothing draws before it, since a buffer on an unconfigured `xdg_surface` ends the connection.
- The app id is sent before the first commit and again when it changes.

Rules settled while building `crabshell-wayland` (0.15.1):

- A toplevel activation goes at the end of the turn, after the windows' commits, and waits while any of the shell's layer surfaces was last sent `KeyboardFocus::Exclusive`, so it follows the commit or destroy that lets go, on the same connection. Hyprland refuses a window the focus while an exclusive layer surface holds the keyboard (`rawWindowFocus`, 0.57.2) and, when that surface lets go, focuses the window that had it before. So on Sway too, an activation asked while such a window stays open waits for it to let go. Only the last activation asked waits, one for a window gone by then is dropped, and the wait needs no wakeup: the loop sends it in the turn the window lets go. Proven on the wire with the fake compositor.
- Hyprland's `zwlr_foreign_toplevel_handle_v1.activate` calls `activate(true)`, which ignores `misc:focus_on_activate` (checked in 0.41, 0.48 and 0.57.2), so `cx.toplevels().activate(id)` focuses a switcher's pick on Hyprland as on Sway and niri, with no Hyprland address.

Rules settled while building `crabshell-wayland` (0.16):

- The first `watch_toplevels` binds Hyprland's `hyprland_toplevel_mapping_manager_v1` version 1 where it is offered, before the toplevel manager, and asks it for each toplevel's window address as the toplevel is announced. The answer is kept as `0x` and lowercase hex, as Hyprland's IPC writes `address`, and a `failed` leaves it `None`. Each mapping handle is destroyed at its answer. Proven with the fake compositor, which offers the protocol's server side.
- The watch also hears the ids of the toplevels activated since the first watch, the last one first: a `done` that says `activated` moves its toplevel to the front, and a `closed` or `finished` takes it out. A window focused before the shell started is in it only once the compositor says it is activated, which every compositor does for the focused window when the manager is bound.
- Night light binds `zwlr_gamma_control_manager_v1` version 1 at startup and asks for an output's control only while a temperature is set, the shell is alone and the output is listed, an output announced later included. Each `gamma_size` from 1 to 65536 gets one memfd of red, green and blue ramps, each rising from 0 to that channel's share of white: Tanner Helland's black-body fit over its value at 6500 K. Another temperature sends the ramps again on the same controls, and `None` destroys them, which the protocol says restores the output's own. A `failed`, as while wlsunset holds the output, or a size past the cap is logged, and that control is destroyed and not asked for again until night light turns off and on.
- <a id="work-areas"></a>`watch_work_areas` holds, until its last watch ends, one probe per output: a `Background` layer surface named `crabshell-work-area`, anchored to all four edges, with an exclusive zone of 0 and no keyboard, committed once without a buffer and never again. layer-shell's `configure` carries a size and no position, so `OutputInfo::work_area` is a logical size: what other layers' zones leave, where the compositor places a window anchored to all four edges. sctk acks each configure; the probe never commits, so its ack sets off no arrange. A configure with a side of 0 leaves the work area `None`. A new `wl_output` description keeps the work area, and a changed one is told as `Event::OutputChanged`. An output's probe goes with the output, a probe the compositor closes is dropped, and the probes go with the last watch, which sets every work area back to `None`. A shell with no watch makes no probe.
- <a id="window-renderer"></a>Each pass works out every configured window's renderer: `force_renderer`'s (`CRABSHELL_RENDERER`), else the window's own `renderer`, else `set_renderer`'s default. The surface keeps the one it asked for, for `gpu_wanted`, and the one it draws with, which the renderer answers when told the window's choice, once a pass and just before the window's draw: a device that opened between two asks would draw without the repaint. A change of the one it draws with drops its damage history and asks for a frame, so each of its buffers is repainted whole, while the other windows keep their pixels; a window asking for the GPU while the device opens keeps its CPU pixels. While a thread opens the device, a calloop ping is in the loop. Its one wakeup only runs the pass, which takes the device, and each window that asked for it repaints whole on it. At the end of each turn, once popups and hidden panels have dropped their surfaces, a turn in which no shown surface asked for the GPU closes the device, or gives up the one opening, and takes the ping out, so a device given up wakes nothing. Nothing else is armed for it, so the device goes in the turn its last window does and no wakeup comes later. A window's first frame never waits for the device, so `crabshell preview --ipc` catches a GPU window its call opens within the 500 ms it waits, on the CPU if the device isn't ready yet.
- A panel that sent keyboard interactivity `none` doesn't have the keyboard, as layer-shell says such a surface never does: after each turn's passes, a keyboard in a panel whose last sent `keyboard_focus` is `None` leaves it as at `wl_keyboard.leave`, so `focused` turns false and the keys a compositor sends on are dropped. The compositor's next `enter` counts again. SwayFX 0.6 (sway 1.12.0, wlroots 0.20.2) sends no `leave` when the only surface with the keyboard gives it up, and keeps sending keys; it sends a new `enter` when the panel asks again.
- `Platform::trim_buffers` calls `Renderer::trim_idle_images` once no animation runs, no GIF plays, no decode is in flight, no keyboard is focused on a shell surface that still exists, no lock surface is open, and every shown surface has no damage, no waiting frame callback and no active held frame. No timer is armed, so idle eviction adds zero wakeups. When an evicted picture later decodes on a redraw with no cached fallback (`Renderer::blank_wait`), `Surface::draw` holds the commit (up to `FIRST_FRAME_HOLD`, never re-arming a second hold on the same wait after timeout) and resets `slot.age` and damage history so the compositor keeps showing the previous frame without flashing blank. Brand-new `Image` widgets appearing after the first commit never trigger `blank_wait` or hold commits.
- A window that can't draw, because every buffer is busy or its size is past the buffer limit, is tried once a pass. `Surface::blocked` keeps it from asking for another pass by itself, so the turn ends and its warning is logged once. The next turn tries again.
- `EventLoop::with_connection` flushes the connection after binding the globals, so the compositor's first answers arrive while the shell builds its windows.
