# 0051. The clipboard

Status: accepted

## Situation

People want an answer, or one block of code from it, in another program, and show
the agent a screenshot without saving it first. Selecting in the terminal gives
broken lines and lost Markdown. The clipboard belongs to the desktop in front of the
person, which over SSH is not the computer that HEALIX runs on.

## Decision

Copying:

- On a desktop the system takes the text: `wl-copy`, `xclip` or `xsel`, `pbcopy`, and
  the API of Windows. Text goes to programs only through their input.
- Over SSH, or if none of these works, the terminal is asked with OSC 52. In tmux that
  is done by `tmux load-buffer -w`, which works with the settings tmux comes with; if
  it fails, by the sequence itself, plain and passed through. For screen the
  sequence is cut into short strings.
- No terminal answers, so HEALIX says "sent to the terminal". Only what a system has
  accepted is called copied. More than 100,000 characters in Base64 are refused,
  because many terminals drop them without a word.
- Control characters are left out, except tabs and line ends: pasted into a terminal
  they could act. Everything else stays exact.
- `/copy` reads the stored messages of the daemon (`session.history`) and not its
  events. They follow a conversation that went back or was branched, and exist in
  daemons that are older. An answer is what ends a turn: what the agent says before it
  calls a tool does not count, and parts that the output limit has cut are joined
  without anything between them. A cut answer counts when the work has stopped.
- Conversation and dashboard use one function, `clipboard::copy`.

Pictures:

- Ctrl+V as in Claude Code, and Alt+V, because many terminals on Windows never pass on
  Ctrl+V. Both work everywhere. Nothing else reads the clipboard.
- A word such as `[Image #1]` takes the place in the input at once, so that what is
  typed meanwhile stands behind it. Enter waits until the content is there. If it
  is text, that is inserted; if there is none, the word goes and a message says why.
- A word belongs to the text it was put into. The input, a draft, a prompt set aside
  and each prompt in the history carry what their words mean, and are only moved
  together with it. The meaning is the beginning of the picture's hash, which the
  history of prompts notes with the conversation. So a prompt that is brought back,
  and changed or not, has its own pictures if this terminal still holds them, and
  none otherwise. Numbers go on for as long as the conversation does, also in later
  visits; if two terminals use the same one, the hash tells them apart. Before a
  prompt goes with a word that has no picture, the person is told once; Enter again
  sends it, since such a word can also just speak of an earlier picture.
- A picture is preferred if there is also text. The key is for pictures, and the
  terminal's own key pastes text. If Finder has a file, its path is inserted.
- The bytes go with `task.submit`, not as a path. A daemon on another host cannot read
  a file of this computer, no temporary file is needed that has to be hidden and
  removed, and the prompt and its pictures arrive together or not at all. The
  bytes go into the table `images` of [ADR 47](0047-images-in-a-conversation.md), and the
  task names them by hash. From there on they are like any attached image.
- The permission rules for files do not apply: no file is read, the person has given
  the picture. Checks and limits are those of ADR 47, on both sides.
- If the daemon stops between storing a prompt and attaching, the picture is attached
  when the task goes on, also that of a prompt which joined the task. The task knows
  the place of its prompt, and what stands after that, compacted or not, is not
  attached again.
- A request with pictures can take minutes on a slow line, and pings wait behind it.
  While the line takes more of it, a missed ping does not count; when all has been
  written, eight are allowed instead of three, because the rest moves through buffers
  that nobody can look into. The daemon waits for the next bytes and not for the
  whole request. If the connection is lost three times, the request is given up
  and the person is told. Anything without a long request is found dead as before.

Programs run without the variables that hold credentials, for at most 5 seconds (10
for `osascript`), with bounded output, and never on the task that draws. The API of
Windows can wait for the owner of the clipboard, so it is called on a thread of its
own that is given up after the same time.

Windows hands out bitmaps, which GDI+ makes into PNG; it is part of the system. The
header is checked first, because GDI+ believes it. On macOS a script for `osascript`
reads PNG, or converts TIFF with AppKit.

## Not chosen

- A crate such as `arboard`: it brings libraries for pictures and, on Linux, for X11 and
  Wayland, and its process has to stay alive to keep the content. A few calls
  and programs that are there do the same.
- PowerShell on Windows: it takes about a second to start, and security software takes
  an encoded command that reads the clipboard for an attack.
- A temporary file and `@path`: only works where the daemon is on this computer.
- Asking the terminal for its clipboard (OSC 52 with `?`): most refuse, and the rest
  only give text.

## Consequences

Without `wl-clipboard` or `xclip` no picture can be read on Linux. Whether HEALIX runs
over SSH is taken from the environment, so a tmux that was started on the desktop and
is reached over SSH copies to the desktop. A picture that came with a task that never
ran stays in the database until its session is deleted. A terminal keeps the last 44 MB of
pictures for prompts that are sent again. An older version that reads the history of
prompts skips those with pictures. Versions
before 0.1.4 refuse pictures from the clipboard, which is said before anything is sent.
