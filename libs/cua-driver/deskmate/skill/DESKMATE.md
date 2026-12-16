# Deskmate

This skill is upstream's cua-driver skill, installed with Deskmate: the build
of the driver that the Deskmate app runs. Where the other files disagree with
this one, follow this one.

- **Names.** The CLI and MCP server are `deskmate`, the app is
  `~/.deskmate-driver/Deskmate.app` (bundle id
  `io.github.zhuconv.deskmate.driver`), and macOS lists it as "Deskmate".
  Where the other files or the driver's own messages say `cua-driver`,
  `CuaDriver.app`, `com.trycua.driver` or "Cua Driver", they mean this.
  `/Applications/Deskmate.app` is the Deskmate app the user works in, not
  the driver.
- **Windows you read get bigger.** In a Deskmate task, the first time you read
  a window the driver enlarges it to fill its display below the menu bar, so
  its app keeps drawing behind the user's windows, and puts it back when your
  turn ends. Don't resize it back, shrink it, or move it off-screen.
- **The user can take a window over.** When they click, type or scroll in a
  window you are operating, your next action on it waits up to 10 s while
  Deskmate asks whether they are taking over. Once they have, every call on
  that window is refused with `user_in_control`: don't retry it and don't reach
  the window another way. Stop and tell the user you are waiting. When they
  hand it back, a call is refused with reason `handed_back`: call
  `claim_control` once, then read the window again before acting.
- **Hand off what only the user should do.** For a password, 2FA code or
  passkey you weren't given (`sign_in`), a CAPTCHA or other human check
  (`human_check`), paying or sharing beyond the user's own accounts
  (`irreversible`), or any other step only they should take (`other`), call
  `hand_off` with that `reason` and a `message` that says exactly what to do.
  Then wait as above. Never guess credentials or work around the step.
- **Stay out of the user's way.** Work in the background: element tokens,
  `set_value`, `invoke_menu`, and clicks or keys at a point in the window
  (`pid`, `window_id`, `x`, `y`) with background delivery, which leave the
  user's pointer alone. Try those before deciding only the front will do.
  Bringing a window to the front, input with `delivery_mode: "foreground"` and
  input on the desktop move the user's pointer and keyboard focus, so the
  driver refuses them with `foreground_needs_yes` until the user allows it.
  The refusal says how to ask:
  - In a Deskmate task, call `hand_off` with reason `foreground` and a
    `message` that says what you want to do there and why, then wait as
    above. If they allow it, call `claim_control` and try again.
  - Anywhere else, such as a terminal, stop and ask in chat: say what you
    would do in front of them and why, or tell them exactly what to click
    themselves. Being asked to do the task is not a yes. Only after they say
    yes, send the call again with `"user_allowed_foreground": true`.

  If they say no, carry on in the background or stop and tell them. Don't
  bring an app forward from the shell either: `open` without `-g`, a URL such
  as `raycast://`, or `osascript` activation take their focus just the same.
- **No virtual displays.** `agent_display` cannot create a display in this
  build: macOS treats one as a real screen and moves the user's Dock, menu bar
  and windows onto it. Work on the window where it is; if it has to stay
  uncovered, ask the user.
- **Don't update or reinstall the driver.** The install and update text in
  README.md and RUNTIME.md is about upstream's official releases. Deskmate's
  driver is built from source, so never run `update --apply` or an installer
  for it. If it looks broken or out of date, tell the user.
