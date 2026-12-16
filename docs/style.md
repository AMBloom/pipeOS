# Style guide

How every page of the box looks and speaks (#423). Sam approved the direction
on 2026-12-15 from three drawn screens, which are in `docs/screens/`: open
`docs/screens/index.html` to see everything named here. `docs/screens/box.css`
is the look itself, and the first real page starts from it.

## The feel

A good GNOME desktop application: calm, rounded, plain, and made with care.
Two drawings were turned down on the way. One was "a little too Microsoft"
(flat colour tiles, navy buttons). One pretended to be a terminal (one
monospace face, brackets, frames). Do not go back towards either.

One thing on a page is bold: the picture of the box with its verdict. All
else is quiet.

## Colour

Named at the top of `box.css`, each with a light and a dark value. A page uses
the names and never a colour of its own.

| Name | For |
|---|---|
| `window`, `side`, `card` | the page, the sidebar, a list or a dialog's list |
| `ink`, `quiet` | text, and text that only supports other text |
| `accent` | the one button for the thing to do next, what is chosen, focus |
| `ok`, `warn`, `bad` | status, and nothing else |

- Status is never told by colour alone: there is always a word or an icon.
- Text has a contrast of at least 4.5 to 1 with what is behind it, in both.
- Light or dark follows the reader's own system.

## Type

Cantarell, regular and bold, carried by the box. 16 px for text, 15 px for the
second line of a row, 14 px at the smallest. Bold is for a title, the name of
a row and a button. Nothing is in capitals, italic or monospace, except a
file's contents or a program's output when a person opens it.

## Parts

Setup and every page use only these. A page that needs another adds it here
first.

| Part | What it is | Rules |
|---|---|---|
| Header bar | the page's title in the middle | Holds the way back in setup, and the button for the sidebar on a phone |
| Sidebar | the pages, in three groups, each with an icon | The current page is marked; a number shows what waits |
| Verdict | the picture of the box, a title, one or two lines, at most one button | First on a page, and only where there is a state to tell: working, failed or busy |
| List | things of one kind in one rounded box, with a title above it | Never a list inside a list |
| Row | an icon, a name, a second line, and one thing at the end | The end is a button, a chevron, or a word of status; never two |
| Folding row | a row that opens to show more | For what most people need not see |
| Button | soft grey | Says what it does: "Back up now", not "OK" |
| Main button | teal; the large round-ended form in a verdict and in setup | At most one on a page or in a dialog |
| Field | a row with its label above what is typed | The help or the error goes under the list |
| Choice | a row with a round or square mark | The whole row can be pressed |
| Progress | a bar, with the steps listed below it | Only when the amount done is known |
| Dialog | a question, what happens, two buttons | The safe answer is first and the action second |
| Dots | where one is in setup | With "Step 2 of 6" in words in the header bar |

Every part that can be pressed has these states: at rest, under the pointer,
with the keyboard's focus, and, if it can be unavailable, unavailable. A
button that is unavailable has the reason in words near it.

A dialog is asked only before something that restarts the box, loses
something or cannot be undone. What would be lost is named, after the word
"Lost:".

## Layout

- One column, at most 40 rem wide, in the middle; setup's is 34 rem.
- The order on the first screen: the verdict, what needs you, what you can do
  now, the next runs, the checks.
- Below 50 rem the sidebar is behind a button. Nothing scrolls sideways at
  320 px, and what is pressed is at least 44 px high.
- Movement only answers something a person did, and stops when their system
  asks for less of it.

## Keyboard and screen reader

- Everything can be reached and used with the keyboard, in the order it is
  read, and the focus can always be seen.
- Real elements: a button is a `button`, a link a `link`, a question a
  `dialog`. One `h1` on a page.
- When setup moves on a step, the focus moves to the new step's title.
- A change nobody pressed for, such as a backup that fails while the page is
  open, is announced (`role="status"`).
- Icons are hidden from a screen reader. A button that is only an icon has a
  name.

## Words

- The machine is the **box**. The people are **Owner** and the other roles
  by name.
- Terse status. When something goes wrong: the status, the cause, then the
  one thing to do. "Backup failed at 02:10. Drive not found. Plug it in and
  press Back up now."
- Words an office uses. A signature, a slot or a partition is not mentioned
  unless the person has to do something about it.
- A button and what it leads to use the same word: "Install" leads to
  "Installing", and not to "Upgrading".
- No apology, no exclamation mark, no joke. An empty page says what will be
  there and how to start.
- A time is "today 02:10", "Friday 16:04" or "2 March", on the 24-hour clock.

## How pages are made

Plain HTML, CSS and JavaScript, with no build step and nothing fetched from
outside the box. Icons are drawn for pipeOS on a 24 by 24 grid, in one line
thickness, and take the colour of the text.
