## Dialogs

A command that asks before it acts runs as a dialog (`dialog::run`). The words
that dialogs share are functions in `gage-cli/src/dialog.rs`. Use them. Do not
write new wording for something a function already says. Tests in that file fail
when another file has its own.

- Write every line with `dialog::log`, never with `cliclack`'s log functions. It
  wraps the text to the dialog's width. A line is only broken at spaces, so a
  ticket, a URL, or a path stays whole.

- A dialog that stops, removes, or leaves something starts with
  `dialog::about_to`, shown as a warning: "You are about to leave hub 95955962bb
  (ada@box)." Name the thing as its id, then its name in brackets.

- A dialog that installs or sends something starts with "This will ...", shown
  as info.

- Say what is NOT deleted, in those capitals: "Your sessions will NOT be deleted
  from the hub."

- The question is "Continue?" (`dialog::confirm_prompt`). Yes is selected for
  what adds something. No is selected for what removes something.

- Sessions are never deleted from a hub unless the user asks for it, and then
  types I AGREE (`dialog::agree`). Where a dialog offers it, ask with
  `dialog::confirm_delete`, which selects No.

- Deleting local files asks with `dialog::confirm_irreversible`.

- `-y / --yes` skips what a dialog asks. By itself it never deletes sessions
  from a hub.

- A command that only sets a value has no dialog. It prints the result, as
  `gage config set` and `gage source default` do.

- Do not explain details in an error. Say what could not be done, as in "cannot
  remove hub site ada@box". The docs have the rest.

When the user gives wording for a dialog, use it as given, and use the same
wording wherever the same thing is said.
