# Menus

Items that can't act now are greyed out rather than hidden. Submenus open to the
right. Most items have an icon on the left and a shortcut on the right.

## File

| Item | Shortcut | vmcraft |
| --- | --- | --- |
| New Virtual Machine… | Ctrl+N | Done (Ctrl+N) |
| New Window | | Done (UI.6): starts vmcraft again, a window of its own on the same library |
| Open… (opens a VM's configuration file) | Ctrl+O | Done (Ctrl+O): a VM folder; one another program keeps, with a `.vmx`, opens in the import form (M7.5b) |
| Scan for Virtual Machines… (find VMs in a folder and add them) | | Done (UI.7): a folder, then a list of what was found with the new ones ticked, and Add to Library |
| Configure Auto Start VMs (which VMs start with the computer, in what order) | | Done (M9.8): the VMs that start, in order, each with its delay and whether the next waits for its guest agent; Add, Move Up and Down, and Don't Start |
| Close Tab | Ctrl+W | Done (Ctrl+W) |
| Connect to Server… | Ctrl+L | Left out of v1.0 (`host.add`, planned after v1.0: the API stays local), so release builds hide it |
| Export to OVF… | | Done (M7.6) as Export to OVA |
| Exit (with VMs running, asks what happens to them first) | | Done (Quit, the same as closing the window; see "Closing the window" in main-window.md) |

vmcraft also has Import VM Folder, Import OVA or OVF (M7.5) and Import .vmx Folder (M7.5b) in File; the last two open the same Import a VM form.

## Edit

Cut, Copy, Paste, Virtual Network Editor and Preferences. *vmcraft: Copy IP Address,
Virtual Network Editor and Preferences (done, M9.8: OS Images, Guest Tools and Isolation
pages, the settings of this computer rather than of one VM). Text fields have their own
Cut, Copy and Paste.*

## View

| Item | Shortcut | vmcraft |
| --- | --- | --- |
| Full Screen | Ctrl+Alt+Enter | Done (Ctrl+Alt+Enter) |
| Console View (the guest's screen without the summary) | | Done (Open Console) |
| Stretch Guest ▸ keep aspect ratio, or free | | Done (UI.4): Fit to Window and Stretch Freely |
| Fit Guest Now (resize the guest's screen to the window) | | Done as a setting (Autofit Guest) |
| Fit Window Now (resize the window to the guest's screen) | | Done (Fit Console) |
| Autosize ▸ (when to fit automatically) | | Done as Autofit Guest |
| Customize ▸ (show or hide the library, thumbnail bar, toolbar, status bar) | | Done, as View items rather than a submenu (UI.4, UI.6) |

## VM

| Item | Shortcut | vmcraft |
| --- | --- | --- |
| Power ▸ | | Done as a submenu (M9.8); see "Power" below |
| Removable Devices ▸ (each CD/DVD, USB device, network adapter, sound card: connect, disconnect, settings) | | Done (Removable Devices, and the console's device bar) |
| Pause (freeze the VM in memory, without saving it to disk) | Ctrl+Shift+P | Done (UI.3, Ctrl+Shift+P): a check mark while paused; again lets it run on |
| Send Ctrl+Alt+Del | | Done |
| Grab Input (send the keyboard and mouse to the guest) | Ctrl+G | Done (UI.4), Ctrl+G; a click on the screen also does it |
| SSH ▸ (connect to the guest by SSH) | | Done as Connect now (SSH or RDP) |
| Snapshot ▸ Take Snapshot…, Revert to Snapshot, Snapshot Manager | Snapshot Manager: Ctrl+M | Done as a submenu (M9.8): Take Snapshot, Revert to Snapshot (the current one, in one step) and Snapshot Manager (Ctrl+M since UI.11) |
| Capture Screen (save a picture of the guest's screen) | Ctrl+Alt+PrtScn | Done (UI.4), no shortcut: Ctrl+Alt belongs to the console's release keys |
| Manage ▸ | | Done as a submenu (M9.8); see "Manage" below |
| Install (guest tools)… | | Done (Install Guest Tools) |
| Settings… | Ctrl+D | Done (Ctrl+D) |

### Power

The same list opens from the VM menu, the library's right-click menu and the toolbar's
power drop-down. The first group asks the guest; the second acts on the virtual
hardware.

| Item | Shortcut | vmcraft |
| --- | --- | --- |
| Start Up Guest | Ctrl+B | Done as Power On (Ctrl+B) |
| Shut Down Guest | Ctrl+E | Done (Ctrl+E) |
| Suspend Guest | Ctrl+J | Done as Suspend (Ctrl+J since UI.11; it was Ctrl+Z, which text fields take for Undo) |
| Restart Guest | Ctrl+R | Done (UI.11, Ctrl+R): through the guest agent. Without one it says so and points to the guest tools or Reset, since the virtual power button only shuts a guest down |
| Power On | | Done |
| Power Off | | Done |
| Suspend | | Done (vmcraft has one Suspend) |
| Reset (a hard reset, without asking the guest) | | Done (UI.3) |
| Power On to Firmware (start in the UEFI or BIOS setup screen) | | Done (UI.3): UEFI VMs open OVMF's setup screen; BIOS VMs show SeaBIOS's boot menu prompt for a minute (SeaBIOS has no setup screen) |

vmcraft also has Power On and Connect (done, M9.8: starts the VM, then connects as
Connect Now does once the guest answers, giving up after five minutes), Resume and
Discard Saved State, at the end of the submenu.

### Manage

| Item | vmcraft |
| --- | --- |
| Change Hardware Compatibility… (move the VM to a newer virtual hardware version) | Done (UI.7) as Upgrade Machine Version: to this QEMU's newest machine version, which matters (clipboard state is saved only on 10.1 and later) |
| Clone… | Done |
| Upload… / Download… / Permissions… (to and from a remote server) | Left out for now: the API stays local |
| Delete from Disk | Done (UI.2): after a confirmation naming what goes; refused while the VM runs, for a template with clones and during a job |
| VNC Connections (who is connected) | Left out: vmcraft's VNC is a private socket, never on the network |
| Message Log | Done (View VM Log, Open VM Log Folder) |

vmcraft also has Make Template, Generalize Windows, Move to Another Host, Take Move
Back, Check Files and Remove from Library.

## Tabs

A numbered list of the open tabs with a dot by the current one, then Go to Home Tab,
Next Tab (Ctrl+Tab) and Previous Tab (Ctrl+Shift+Tab). *vmcraft: done (UI.6, 17 Dec
2026), in the other order: Go to Home Tab, Next Tab and Previous Tab (going round
through Home), then the open tabs by name (the first nine), with no dot.*

## Help

Help Topics (F1), Support ▸, Hints ▸, Software Updates, and About. *vmcraft: View vmcraft
Log, Open Log Folder and About are done; Help Contents (F1) is planned (M9.11, the user
guide), greyed out until then. Software Updates
is left out: craft-launcher does all updates.*

## The library's right-click menu

Right-clicking a VM in the library opens: Close Tab; Mark as Favorite, Rename…, Open
VM directory, Remove; the Power ▸, Removable Devices ▸ and Pause items; Send
Ctrl+Alt+Del and Grab Input; SSH ▸, Snapshot ▸ and Capture Screen; Manage ▸ and the
guest tools item; Settings…. *vmcraft: done (UI.2, 17 Dec 2026), shorter and in
groups: the power items; Connect Now and Open Console; Take Snapshot, Revert to
Snapshot and Snapshot Manager; Rename…, Clone… and Move to Another Host…; Settings… and
Open VM Folder; Mark as Favorite (a check mark), Remove from Library and Delete from
Disk. Right-clicking a VM also brings its tab to the front, so the menu acts on it.*

## Keyboard shortcuts for a running VM

| Action | Reference | vmcraft today |
| --- | --- | --- |
| Pause | Ctrl+Shift+P | Ctrl+Shift+P |
| Grab Input | Ctrl+G | Ctrl+G |
| Suspend | Ctrl+J | Ctrl+J |
| Restart Guest | Ctrl+R | Ctrl+R |
| Snapshot Manager | Ctrl+M | Ctrl+M |
| Take Snapshot | none | none |

Shortcuts are behaviour, not artwork. Since UI.11 (22 Dec 2026) these all match, so the
keys people already know do what they expect.
