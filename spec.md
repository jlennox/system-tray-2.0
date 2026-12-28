I would like a better hidden icon fold on the Window's system tray (mini-iconified programs).

Problems:
- The order of the icons seems random, so I can't keep going by location.
- Icons are tiny on modern displays, and their generally ambigious "blue blob with random white scratches in the middle."
    - We can't make them bigger, so our UI will keep them the same size.
- There's 20 of them, and I only frequently use a few of them.

What I want:
- I want the "Show hidden icons" UI replaced.
    - The original UI still shows if Shift is held while clicking the arrow.
- Show them as a list with the columns: {checkbox}, {program.exe} (.exe trimmed), {icon}, {tool tip text}
- Allow reordering by column, there should be headers to click on.
- The checkbox "pins" the program to the top. Pinned programs aren't sorted, but they can be dragged to be reordered.
- The general functionality of this UI should follow the normal "Show hidden icons" UI in that once focus is lost, it hides (presuming that's how Show hidden icons does that)
- Clicking/dbl clicking/right clicking/etc the row has the same functionality as doing this to the icon.

Implementation:
- Program this in rust. Use latest'ish version and features.
- Watch Explorer's tray with a read-only hook (changed 2026-11-11 from the RetroBar approach of a decoy Shell_TrayWnd
  ahead of Explorer's, which broke taskbar features such as Close on a taskbar button and Spotify's thumbnail buttons):
    - A WH_CALLWNDPROCRET hook on Explorer's taskbar thread reports each Shell_NotifyIcon call Explorer receives.
    - Explorer stays the only Shell_TrayWnd and handles every message itself.
    - At startup, broadcast TaskbarCreated so apps that are already running register their icons again.
- Put our own icon in the visible part of the tray to detect the mouse clicks.
    - No hot key addition/change is needed, it's ok there is none.
- Any per program setting save should be key'ed by the .exe name, not full path, because often version changes are in the path.
    - Even if we start with only one option, make the value an object for future expansion, ie, `{ settings: { "foo.exe": { pinned: true } }`

Concessions:
- If anything here seems unrealistic to implement, please push back.
- If there's any obvious questions or missing features, please ask upfront.

Robot's questions:
  2. Which icons are listed? [All of them, including the ones Windows shows on the taskbar, so there's one place with a stable order.]
    All
  3. What happens to a pinned program that isn't running? [Its row stays, greyed out, so pinned positions never shift. That directly fixes your first problem.]
    Not shown
  4. Does "reordering by column" mean clicking a header to sort ascending/descending? [Yes. Program and Tooltip can be sorted, Icon can't, and the sort is remembered.]
    Yes
  5. Program column: raw exe name or a friendly name? Raw names look like SecurityHealthSystray, NVDisplay.Container, explorer. [Exe name. The tooltip column tells the generic ones apart.]
    How about raw name with a tooltip of full path + exe
  6. Tooltip column: some tooltips are multi-line, and some are empty (Discord, Dropbox, OBS). [Show the first line, and the full text on hover.]
    yes, do that.
  7. Placement? [Above the tray area on the primary monitor, like the native flyout. Esc also closes it.]
    yes, do that.
  8. Language and framework? [C# on .NET 10 with WPF, started with Windows from the registry Run key.]
    Rust, latest'ish version please.
  9. Extras for v1? A box to filter the list by typing, and support for the hover popups some apps show. [Filter yes, hover popups no.]
    filter yes.