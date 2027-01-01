# Polish bar: what 0.9.0 measures

The polish bar for v1.0 is in the design doc ("Polish bar for v1.0"): each check is
measured on the same Linux host against VMware Workstation with the same guests. This
page records where the 0.9.0 beta stands (27 Dec 2026). The comparisons with VMware
are a manual run (`BUILDING.md`, "Speed checks") that hasn't been
done yet, so no row that needs one is marked met.

| Check | Target | 0.9.0 | Where it stands |
| --- | --- | --- | --- |
| Windows 11 unattended install, ISO to usable desktop with tools | No manual steps; within 120% of VMware's time | No manual steps. Windows Server 2019 evaluation (no Windows 11 ISO at hand, decided 24 Dec 2026): installed with the tools in 9.9 minutes, `bench windows` (M9.7) | Waiting for the VMware run and a Windows 11 ISO |
| Cold boot to desktop, Windows 11 and Ubuntu | Within 110% of VMware | Debian 12 cloud image to a login prompt 9.9 s (firmware 1.6 s); Windows Server 2019 to Remote Desktop 10.3 s (M9.7) | Waiting for the VMware run; Ubuntu desktop and Windows 11 not timed |
| Window resize changes guest resolution | Under 1 second, both guests | The console asks the display for the window's size, and QEMU takes it (real test at the firmware) | Not timed with a guest desktop |
| Clipboard text (images later, decided 24 Dec 2026), both directions | Works both guests | QEMU's clipboard channel takes the host's text (real test, no guest agent) | Not checked with spice-vdagent in a Linux or Windows desktop |
| Drag a file into the VM | Works both guests | Settings › Options › Drag and drop is built (UI.8) | Not checked in a guest desktop |
| Mouse | No capture needed; no lag visible in a 60 fps cursor test | Console input to frame (20 keys at a text console, spread across QEMU's 30 ms display tick, PERF.8): with virtio-gpu (Debian 13) 8.3 ms on the D-Bus display, 15.4 ms on VNC; without it (Debian 12's cloud kernel, the EFI framebuffer) 17.1 ms and 16.6 ms, bound by QEMU's tick. M9.7's 23 ms and 4 ms each caught keys at one point of the tick | The cursor test with a guest desktop not run |
| Desktop frame rate (2D, Windows 11, window dragging) | At least 90% of VMware | Not measured | Waiting for the VMware run and a Windows 11 ISO |
| Linux guest 3D (glmark2 or vkmark) | Runs; score recorded | Not measured (the v1.0 viewer is 2D) | Not run |
| Windows guest 3D | Not a v1.0 target | Not measured | Not a target |
| Errors | Every error in the test pass has a mapped, plain message | None unmapped in the real tests on QEMU 11.2 and 8.2, nor in `bench run` (M9.7) | Met for the tests that run here |
| First run on a fresh distribution | Ready to create a VM in under 5 minutes, including fixes | 116.5 s on a fresh Ubuntu 24.04 cloud image (2 processors, nested KVM): 83 s installing the deb with the packages it recommends, 2 s for the fixes vmcraft named (the `kvm` group, Install System Components, the background service, signing out and in); the first VM ran 0.4 s later | Met on the command line (`CHECKS=first-run packaging/linux/test-install.sh`); the window's Set Up screen runs the same commands, not timed apart |

## Timing the first run again

```sh
packaging/linux/package.sh --formats deb
eval "$(packaging/linux/cloud-image.sh ubuntu-24.04 ~/images)"
CHECKS=first-run packaging/linux/test-install.sh dist/vmcraft-*-linux-x86_64.deb "$CLOUD_IMAGE"
```

The checks (`packaging/linux/first-run-checks.sh`) play the person: signed in, an
administrator (sudo and polkit with no password stand for the one password), they
install the package, apply each fix `host readiness` names, sign out and in when a fix
says to, and make and start a VM. Each line has the seconds since the start. A cloud
image's small disk leaves the recommended free space short; that is the person's to
fix and is reported, not counted.
