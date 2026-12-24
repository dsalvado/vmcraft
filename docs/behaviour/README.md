# Behaviour notes

These notes describe how a well-known desktop VM manager behaves: what its windows
hold, what its menus offer, and what its settings change. vmcraft's interface is
built from these notes, never from the other product's code, icons, artwork, names
or wording. That is the clean-room rule the Craft suite asks for (see CLAUDE.md), and
it keeps the design's origin visible.

## How the notes are made

- The notes come from using the other product as a black box on a test machine, with
  a throwaway VM. Nobody reads its code or its files.
- Screenshots are taken only as a local reference while writing. They stay out of
  git (`.gitignore` keeps everything in this folder except Markdown) and are never
  published, since they show someone else's artwork.
- Every note is written in vmcraft's own words, and the other product's name never
  appears. Where it names something its own way (its guest tools, its networks), the
  note uses vmcraft's name for it.
- Layout and workflow may match the reference closely. Icons, colours, artwork,
  product names and wording are vmcraft's own.

## The notes

| File | What it covers |
| --- | --- |
| [main-window.md](main-window.md) | The main window: library, tabs, home page, VM summary page, toolbar, status bar, console and full screen |
| [menus.md](menus.md) | Every menu and submenu, the library's right-click menu, and keyboard shortcuts |
| [vm-settings.md](vm-settings.md) | The VM settings dialog: its Hardware and Options pages, and adding hardware |
| [new-vm-wizard.md](new-vm-wizard.md) | The New Virtual Machine wizard, page by page |

## How vmcraft stands

Each note ends its entries with vmcraft's status:

- **Done**: vmcraft does this today.
- **Planned (id)**: a task in `plan/execution-plan.md` covers it. Until then the
  control is shown greyed out, its tooltip saying which milestone brings it.
- **Not planned yet**: written before 17 Dec 2026, when every such item got a task
  (UI.2 to UI.9 in `plan/execution-plan.md`) and a greyed-out control. Read it as
  "planned, UI.2 to UI.9".
- **Left out**: a decision rules it out, and the reason is given.

Notes made 17 Dec 2026 from the reference product's current release on a Windows host,
with an Alpine Linux test VM.
