# The main window

## Layout

- **Menu bar:** File, Edit, View, VM, Tabs, Help. *vmcraft: all done; Tabs with UI.6
  (see menus.md).*
- **Toolbar,** on the same row as the menus, in groups divided by thin separators:
  1. A power button with a drop-down arrow. When the VM is off it shows a green "start"
     triangle; when the VM runs it shows an orange "pause" bars icon. The arrow opens the
     power menu (see menus.md).
  2. Send Ctrl+Alt+Del to the VM.
  3. Take a snapshot, revert to the current snapshot, and open the snapshot manager.
  4. Show or hide the library; show or hide the thumbnail bar; enter full screen.
  5. Show the console view.
  6. A stretch button with a drop-down: keep the aspect ratio while stretching, or
     stretch freely to fill.

  Every button has a tooltip naming what it does ("Take a snapshot of this virtual
  machine"). Buttons that can't act are greyed out.
  *vmcraft: done (UI.10b, 18 Dec 2026) in this order, after vmcraft's own mark and the
  menus, as icon buttons with their names as tooltips: the power button (vmcraft's own
  green triangle, or orange bars while the VM runs) whose arrow lists Power On, Power On
  to Firmware, Shut Down Guest, Suspend, Restart Guest, Power Off and Reset; Ctrl+Alt+Del;
  the three snapshot buttons; the library, thumbnail bar and full screen toggles; the
  console; Stretch Freely as a toggle rather than a drop-down (Fit to Window keeps the
  shape, Stretch Freely fills the tab). vmcraft's Connect now sits at the row's far end
  with its label. Settings left the toolbar; it stays in the VM menu and on the summary
  page. View › Toolbar hides the buttons and keeps the menus.*
- **Library** on the left: a "Library" title with a close button, a search box ("Type
  here to search") with a drop-down for filters, and a tree. The tree's root is "My
  Computer" with the VMs beneath it. *vmcraft: done (UI.2, 17 Dec 2026): a search box
  over the names and folders, and filters as a row of choices (All, Running, Favorites,
  Templates) under it rather than a drop-down; favorites are listed first. Since UI.10c
  (18 Dec 2026) the list is a tree in a white bordered box: "This computer" (vmcraft's
  name for the root) opens and closes, its VMs under it with vmcraft's own VM icon,
  drawn green with a green start marker while the VM runs. The title is small, with a
  close button that hides the library. The pane is the window's grey with narrow margins;
  the search box and the tree's box stand on it in white, the box with a sunken edge
  (darker along its top and left), reaching down to the status bar however few the VMs.*
- **Tabs** across the top of the work area: Home, then one tab per open VM. Each tab
  has a close button. A VM tab's icon shows when the VM is running.
  *vmcraft: done.*
- **Status bar** along the bottom: hints ("To direct input to this VM, click inside or
  press Ctrl+G") on the left, and small device icons on the right while a VM runs.
  *vmcraft: the status bar shows jobs and notes, and the console's device bar shows the
  devices (LOG.5). The input hint is done (UI.4, 17 Dec 2026): "To send the keyboard
  and pointer to the VM, click its screen or press Ctrl+G."*

## Home tab

A product title, then three large square tiles in a row, each a line icon above a
two-line label: Create a New Virtual Machine, Open a Virtual Machine, and Connect to a
Remote Server. A decorative graphic sits in one corner.
*vmcraft: done (UI.10d, 18 Dec 2026) on a white page under the grey tab strip: the
product's name and version centred over a thin rule, then four large grey tiles, each a
picture of vmcraft's own above a two-line label: Create a New Virtual Machine, Open a
Virtual Machine, Virtual Network Editor, and Connect to Another Host. That last one is
`host.add`, planned after v1.0 ("keep API local for now"), so release builds leave the
tile out (M9.8) and development builds with the preview show it greyed out. No
decorative graphic. Below the tiles, Running now (a vmcraft
extra) lists the running VMs, each name opening its tab, with Connect Now. The app's log
moved off Home; it stays in the Help menu.*

## A VM's tab, while the VM is off (the summary page)

- **Header:** the VM's icon and name in large type.
- **Left column:**
  - Two action links: "Power on this virtual machine" (with the green start icon) and
    "Edit virtual machine settings".
  - **Devices**, a collapsible section: one line per device, icon and name on the left,
    a short summary on the right: Memory (768 MB), Processors (2), Hard Disk (SCSI)
    (8 GB), CD/DVD (SATA) ("Using file C:\…", cut with an ellipsis), Network Adapter
    (NAT), USB Controller (Present), Sound Card (Auto detect), Display (Auto detect).
    Clicking a line opens that device in the settings dialog.
  - **Description**, a collapsible section: "Type here to enter a description of this
    virtual machine." Clicking it edits the text in place.
- **Right side:** a large preview of the VM's screen. While the VM is off it shows the
  last screen it had, or a dark placeholder.
- **Virtual Machine Details**, a collapsible section below the preview: State (Powered
  off), Configuration file (the VM's full path), Hardware compatibility (which product
  version's virtual hardware it uses), Created on (date and time), Last requested
  power-on (date and time).

*vmcraft: done (UI.5, 17 Dec 2026). The page has a column of action links, folding
Devices, Description and Virtual machine details sections, device lines that open
Settings at that device, a description edited in place (`vm.describe`), the details
(state, preset, guest OS, machine, the bundle's folder, created on, last powered on, the
current snapshot), and a powered-off VM's last screen, dimmed (kept in memory while the
app runs; Capture Screen, UI.4, saves a picture to a file the user chooses).*
*vmcraft's look (UI.10e, 18 Dec 2026), against its mockup: the name is blue beside
vmcraft's own VM icon; the action links list only what can run now, each with its icon
(vmcraft's green start triangle and red stop square, craft's icons for the rest), under
the commands' own labels ("Power On" rather than a sentence); device lines are plain,
not blue; with no screen to show, a dark 16:10 placeholder says the state. Kept
different: section titles are craft's (dark, with the rule under them) rather than the
mockup's blue titles with the rule beside; detail names are left-aligned; device names
sit centred in their column.*

## Snapshot manager

A dialog with the VM's snapshots as a tree in a white box on the left, and on the right
what is selected (its name and when it was taken) with a column of buttons: take a
snapshot, go to the selected one, clone it, delete it. Close at the bottom.
*vmcraft: done (M4, the snapshot tree; UI.10e, 18 Dec 2026, the layout): the tree in a
white bordered box, "Selected" with the picked snapshot's name and details, and Take
Snapshot…, Revert to Snapshot, Clone… and Delete in a column. The tree's entries are
choices with a dot rather than a tree with lines.*

## New VM wizard and network editor

*vmcraft (UI.10e, 18 Dec 2026): the wizard's pages open with a white band holding the
page's title and its step ("Step 1 of 5"), as the mockup's wizard. Since UI.12 (23 Dec
2026) the wizard follows its own notes, [new-vm-wizard.md](new-vm-wizard.md). vmcraft's mockup has
no network editor screen (only a note of what it holds), so the editor keeps its own
layout, in the window's theme.*

## A VM's tab, while the VM runs (the console)

- The guest's screen fills the tab. Scroll bars appear when the guest's screen is
  bigger than the tab.
- A yellow banner along the bottom suggests installing the guest tools, with three
  buttons: Install Tools, Remind Me Later, Never Remind Me. A note at its left says
  "Click in the virtual screen to send keystrokes".
- The status bar shows the input hint and the device icons.

*vmcraft: the console, its device bar and Install Guest Tools are done, and so is the
tools banner (UI.4, 17 Dec 2026), shown while the tools are missing or out of date:
Install Tools, Remind Me Later (until the window closes) and Never Remind Me (kept
with the VM). Its note says what the tools bring rather than how to type into the
VM, which the status bar says.*

## Thumbnail bar

When turned on, a strip under the work area shows a small live picture of each open
VM's screen with its name; clicking one opens its tab. It has its own close button.
*vmcraft: done (UI.4, 17 Dec 2026). The picture is live for the VM in front; the
others show their last screen, dimmed, or a dark box. View › Thumbnail Bar or the
toolbar closes it.*

## Full screen

Full screen hides the window's frame, menus and library and shows only the guest,
with a small bar at the top edge for leaving full screen and the main VM actions.
*vmcraft: done (`view.full-screen-console`).*

## Closing the window

Closing the window, or File › Exit, while VMs run asks what to do with them: suspend
them, power them off, or let them run in the background.
*vmcraft: done (UI.11, 22 Dec 2026). With the host agent the answers are Run in Background
(the default), Suspend, Shut Down and Cancel; without it the VMs stop with the window, so
Run in Background isn't offered and the question says why. Shut Down keeps the window open
until the guests have stopped, then closes it; closing it again meanwhile offers Power
Off for a guest that doesn't listen. A VM that can't be suspended keeps the window open,
with the reason. VMs run by another vmcraft process aren't asked about. Kept different:
closing one VM's tab still leaves the VM running without a question.*
