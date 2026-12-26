# Lumen identity: implementation plan

Written: 2026-12-25
Baseline: `eaf5e0d` on `main` (Lumen 0.6.6)
Mock: [mockups/lumen-identity.html](mockups/lumen-identity.html). Open it in a
browser; **Mock guide** at the bottom right walks through it.
Status: accepted 2026-12-26 with the recommended decisions; PR 1 open (#85), PR 2 open (#86),
PR 3 open (#87), PR 4 ready.

## Goal

Give Lumen its own look in place of the VS Code one, and make every action answer
back. The mock rests on two rules:

- **Yellow (lamp) marks where you are**: selected row, active tab, current line,
  focus, and anything waiting for you.
- **Blue (act) marks what you can do or what is running**: primary buttons,
  progress, folders, modified files.

The work is four large phases, one pull request each, stacked. Each PR leaves
Lumen complete and releasable, so the stack can pause after any of them.

| PR | Branch | Delivers | Size |
|---|---|---|---|
| 1/4 | `identity/1-look-and-frame` | Themes, controls, top bar, sidebar switcher, status line | L |
| 2/4 | `identity/2-navigate-and-read` | Command bar, editor, Spotlight, welcome, Settings | XL |
| 3/4 | `identity/3-changes-and-feedback` | Toasts with Undo, notifications, Changes, tasks, tests | XL |
| 4/4 | `identity/4-agents-and-finish` | Agent panel, edit review, final checks, docs | L |

## Where the mock and the app differ

The mock runs on sample data. These points need a different answer in the app.

| Mock | In Lumen today | Plan |
|---|---|---|
| White on the Night primary button, `#2476e0` | 4.43:1; the theme tests require 4.5:1 | Use `#2070d8` (4.80:1) |
| Yellow lines and focus rings in Day | 1.8:1 on white, too faint to see | New `lamp_line` role: `#ffc94a` in Night, `#855a00` in Day |
| Comment color in Night and Day | Under 4.5:1 on the current line and in diffs | `#8a93a6` in Night, `#626d7d` in Day |
| Muted, blue, green and orange text on the Day canvas | 4.2 to 4.5:1 | Darker values, listed in phase 1 |
| Terminal output grouped into blocks | A real terminal, with no knowledge of where a command starts or ends | Restyle only. Blocks need shell integration: follow-up |
| **Fix** button beside a problem | No quick-fix support, and language servers are off in default builds | Show the message, no Fix button: follow-up |
| Percentage on every running job | Only test runs can report a total | Named spinner; a meter only when the total is known |
| Agent edits held until **Keep** | The agent asks before an edit only in some permission modes, and the request has no patch | Show the patch when asked. Edits already made are labelled as made |
| Undo after Move to Trash | `trash` can restore on Windows and Linux, not macOS | Add a small macOS adapter |

Lumen also has screens the mock leaves out: split editors, History, stashes, tags,
conflicts, several repositories, Output, task editors, the CSV editor, previews and
the image viewer. All of them stay, and take the new look through shared colors and
controls.

## Decisions

All four recommendations were accepted on 2026-12-26.

1. **Replace the current themes or add new ones?** Recommended: replace. Night, Day
   and High contrast take over the `dark`, `light` and `high-contrast` settings
   values, so existing settings files keep working. Keeping both looks would double
   the visual testing.
2. **Bundle the interface font?** Recommended: yes, Instrument Sans in regular,
   medium and semibold. The macOS build uses Arial today, which has no medium weight
   here. JetBrains Mono becomes an editor font choice; the platform font stays the
   default. Both use the SIL Open Font License; include the license files.
3. **Settings apply immediately?** Recommended: yes, as in the mock. This removes
   **Apply** and the pending-changes prompt on quit.
4. **Checkboxes replace the Staged and Changes groups?** Recommended: yes. A ticked
   box means staged, so Git behavior is unchanged. A partly staged file shows a
   mixed box.

## Phase 1: look and frame (PR 1/4)

**Outcome:** Lumen looks like the mock at rest, in all three themes.

**Themes** (`src/ui/theme.rs`)

- Replace the three palettes with the mock's values and the corrections above. Add
  roles for `lamp`, `lamp_line`, `lamp_wash`, `lamp_text`, `raise` and `over`.
- On the Day canvas use: muted `#586172`, blue `#0a5fc9`, green `#11703f`, orange
  `#935200`, Claude `#9c4b25`, Codex `#0d7156`. All reach at least 4.6:1.
- Update syntax, diff and terminal colors to match.
- Move hard-coded colors in components to theme roles. The status bar's
  `Color32::WHITE` must go first, because that bar stops being blue.
- Extend the contrast tests to every new pair, with 3:1 for lines and focus rings.

**Controls** (`src/ui/widgets.rs`, `src/ui/dialog.rs`)

- Panes: 10px corners, 1px border, 6px gutter. Buttons and inputs: 7px corners.
- Restyle buttons, icon buttons, inputs, checkboxes, badges, menus, tooltips and
  dialogs once, in the shared code. Add a switch and a segmented control.
- Add `workbench.density` (compact 27px rows, roomy 33px), used by every list.

**Frame** (`src/ui/chrome.rs`, `activity_bar.rs`, `task_launcher.rs`, `explorer.rs`)

- **Top bar, 46px:** project menu, branch with its push count, command bar button,
  Run with its task menu, Agents, Settings. The command bar button opens today's
  palette until PR 2.
- **Sidebar switcher:** Files, Search, Changes and Tasks across the top of the
  sidebar replace the activity bar. The active one shows its name.
- **Status line, 30px:** message, problem counts, position, language server and
  panel toggles on the canvas color. Encoding, line endings and language stay,
  and still drop out first when space is short.
- Agents floats over the editor below 1060px, and the sidebar below 640px.

**Must not break**

- macOS keeps its real window buttons, title-strip dragging and double-click zoom.
  Windows keeps its native title bar and menu. Linux keeps its File menu.
- With the sidebar hidden, its views stay reachable by shortcut, menu and palette.
- Safety notices, agent attention and problem counts keep a visible home.
- Sidebar and panel widths survive the change.

**`AGENTS.md`:** this PR also rewrites the UI principles, which currently require
the VS Code look, its exact colors, 5px corners and system fonts. Otherwise later
work would be told to undo this.

**Done when:** all three themes pass the contrast tests; the frame has no overlap at
480, 860, 1060 and 1440px; and every command reachable before is still reachable.

## Phase 2: navigate and read (PR 2/4)

**Outcome:** one place to go anywhere, and a calmer editor that shows more.

**Command bar** (`src/ui/palette.rs`, `src/ui/navigation.rs`)

- Merge Quick Open, the command palette and Go to Line into one field. Plain text
  finds files and commands, `>` commands, `@` symbols, `:` a line.
- ⌘K opens it. ⌘P, ⌘⇧P and ⌘G still work and open it with the right prefix.
- Keep disabled reasons, recent items, background indexing and focus return.
- `@` uses the language server when there is one. Otherwise it says why it is empty.

**Editor** (`crates/editor-surface/`, `src/ui/editor*.rs`, `breadcrumbs.rs`)

- Restyle tabs: lamp underline, unsaved dot, brief tick after saving.
- Breadcrumb row gains Spotlight, Find and Show changes.
- Lamp tint on the current line and line number; change bars in the gutter.
- **Overview strip** beside the scrollbar for changes, problems and find matches.
- **Notes at line end:** the problem on a line, or who last changed the current line
  (`editor.line_blame`, on by default). Blame runs in the background after the caret
  rests, is cached per file and commit, and is hidden while the file has unsaved
  edits, because its line numbers would be wrong.
- **Spotlight** (⌘L) dims all but the current function. **Focus mode** (⌘.) also
  hides the panels and restores exactly what was open. The function comes from the
  language server when available, otherwise from the existing fold ranges.

All of this is drawn from the existing text layout and never changes the caret,
selection or history. Notes are not selectable or copied.

**Welcome and Settings** (`src/ui/welcome.rs`, `src/ui/settings.rs`, `app/settings.rs`)

- Welcome shows the project, its branch and change count, first actions and recent
  files.
- Settings gets theme preview cards, switches, segmented controls and "Changed.
  Reset". Search, categories and User/Project scope stay.
- Valid changes save at once, and typing is debounced. An invalid value stays in the
  field with its error and is never written. A settings file edited elsewhere is
  still not overwritten.

**Must not break:** ⌘⇧L already belongs to the editor. In a focused terminal, Ctrl+K,
Ctrl+L and Ctrl+J must reach the shell on Windows and Linux.

**Done when:** the existing editor-surface tests pass unchanged; notes and strip line
up under folding, horizontal scroll and every font size; and typing in the large-file
fixture is no slower than the recorded baseline.

## Phase 3: changes and feedback (PR 3/4)

**Outcome:** every result is visible, and most mistakes can be undone.

**Feedback** (`src/app/notices.rs`, `src/ui/notices.rs`)

One rule decides where a message goes:

| Level | Used for | Behavior |
|---|---|---|
| Status line | Saves, copies, routine results | Fades |
| Toast | Results you may want to act on | Leaves after a few seconds; errors stay |
| Dialog | Losing work, or a choice only you can make | Waits |

- Notices gain a title, detail and up to two actions, each an existing typed command.
- Toasts move to the top right, pause while hovered or focused, and show three at most.
- Add the notifications bell with history and unread count, and an Activity list of
  running work with Stop where stopping is supported.
- Move results that need an action off `view.status` (219 assignments today). The
  rest keep working through `observe_status`.
- Add `workbench.quiet_results`, on by default.

**Undo.** Offered only when it is safe, and checked again when pressed:

| Action | How | Not offered when |
|---|---|---|
| Move to Trash | Restore the exact item | The original path is taken, or the item is gone |
| Discard changes | Keep the previous contents in memory | The file is over the size limit or has changed since |
| Commit | Existing soft reset; message returns to the box | Already pushed, HEAD has moved, first commit, or an amend |
| Replace in files | Restore the previous text | Any affected file has changed since |

Trash and Discard keep their confirmations.

**Changes** (`src/ui/source_control*.rs`, `src/services/source_control.rs`)

- One file list with a checkbox and an added/removed bar per file. Line counts need a
  new `git diff --numstat` read.
- The commit button says what it will do, or what is missing. Add the 72-character
  counter.
- Recent commits show which are not pushed, with Push beside them.
- Conflicts keep their own group above the list. Stage by hunk, stashes, amend, sync
  and several repositories stay.
- Diffs gain an inline view beside side by side.

**Tasks and tests** (`src/ui/tasks.rs`, `task_output.rs`, `bottom_tabs.rs`)

- Restyle task rows and the bottom tabs. Output and task-run tabs stay.
- Add a **Tests** tab: one square per test, failures listed with message and
  location. It reads `cargo test` output through a parser in `task-core` with no I/O.
- Cargo runs several test programs, so the total grows as each one starts. Other test
  tools keep the normal output view.

**Must not break:** a failed Git command never clears the commit message. A stale
Undo does nothing except say why.

**Done when:** each Undo has tests for success, refusal and failure; the parser is
tested on real passing, failing, ignored, multi-program and interrupted output; and
Trash restore has been tried on a real Mac.

## Phase 4: agents and finish (PR 4/4)

**Outcome:** it is always clear when an agent needs you, and what it wants to change.

**Agents** (`src/ui/agent_panel.rs`, `src/ui/chat*.rs`, `crates/agent-*`)

- The top bar shows **Needs you**, **Working** or **Agents**, and opens the session
  that is waiting.
- Restyle provider tabs, messages, tool steps, plans, questions and the composer. A
  lamp border means it is waiting for you.
- **Edit review:** add an optional patch to `ApprovalRequest`. Claude's comes from the
  tool input, which `tool_patch` already reads. Codex's comes from the file-change
  item the request refers to; confirm that link with a recorded session first.
  Without a patch, show today's card.
- Buttons keep the provider's own choices and scopes. Never say "not applied" about
  an edit that has been made.
- **Ask to fix** on a failed test or task puts the failure in the composer for you to
  read and send. It does not send by itself.

**Finish**

- Check every screen in all three themes, including those the mock leaves out.
- Check reduced motion, keyboard-only use, spoken names and UI scale from 75% to 200%.
- Update the README text and screenshots, `AGENTS.md` and
  [pending-activities.md](pending-activities.md).
- Remove unused colors, icons and code from the old look.

**Done when:** an approval shows its patch for both providers, or falls back cleanly;
approving always answers the exact request shown; and no screen still has the old
look.

## Stacked pull requests

```text
main
 └─ identity/1-look-and-frame          PR 1 → main
     └─ identity/2-navigate-and-read       PR 2 → PR 1's branch
         └─ identity/3-changes-and-feedback    PR 3 → PR 2's branch
             └─ identity/4-agents-and-finish       PR 4 → PR 3's branch
```

- Start from current `main`. `feat/plan-review` is already merged, so do not build on
  it. This plan goes in as the first commit of PR 1.
- Titles end with "(Lumen identity 1/4)" and so on. Each description links this plan,
  shows before and after screenshots, and names its neighbors in the stack.
- Within a PR, keep one commit per heading above, so a large PR can be read in parts.
- Review fixes go on the PR they belong to, then merge upward into the later branches.
- Merge from the bottom with merge commits, as earlier stacks did. Point the next PR at
  `main` before deleting the merged branch.
- Do not release between PR 1 and PR 2 unless needed: PR 1 changes the look before the
  command bar is ready.

## Checks for every PR

- `cargo fmt --all --check`, `cargo test --workspace` and
  `cargo clippy --workspace --all-targets -- -D warnings`. The baseline is 1,512
  passing tests.
- `cargo test --features language-server`, which CI also runs.
- `cargo check --target x86_64-pc-windows-gnu` and `cargo xtask bundle`.
- `LUMEN_CAPTURE` screenshots before and after, in three themes at narrow, default and
  wide sizes, using a throwaway folder and profile. Extend its commands for new screens.
- Tests that look for old labels such as `EXPLORER` change with the label. Tests of
  behavior do not change to fit the design.

## Main risks

| Risk | Response |
|---|---|
| Large PRs are hard to review | One commit per heading, screenshots, no unrelated fixes |
| Later branches conflict with early review changes | Settle decisions 1 and 2 before PR 1; merge fixes upward at once |
| Line-end notes or the strip slow down large files | Draw visible rows only; compare with the recorded baseline |
| Undo damages newer work | Check state again when pressed, and refuse when unsure |
| Windows is only compiled, not run | Say so in each PR; native testing remains open in pending activities |

## Follow-ups, not in this plan

- Terminal command blocks, through shell integration.
- Quick fixes from language servers.
- Test results for tools other than `cargo test`.
- Turning on language servers by default.
