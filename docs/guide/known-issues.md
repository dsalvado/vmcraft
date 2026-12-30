# Known issues

What doesn't work yet in this release, and what to do meanwhile. Report anything else
as [Troubleshooting](troubleshooting.md) says.

## Bringing an isolated VM in as Regular needs the command line

When you move an isolated VM to a computer that can't give it what it asks for, the
Move In form doesn't yet offer to bring it in as a Regular VM. Run
`vmcraft-cli vm move-in` with `--as-regular` instead: its isolated settings are kept
for later. See [Resource isolation](isolation.md#moving-an-isolated-vm).

## On an X11 desktop the pointer can leave the console

When you click the console, vmcraft asks the desktop to lock the pointer to the
window. Wayland desktops do; X11 desktops can't lock it, so the pointer can still
leave the window while the keyboard stays with the guest. Press and release
**Ctrl+Alt** to give the keyboard back. Choosing a Wayland session at sign-in (the
default on most distributions) avoids it.

