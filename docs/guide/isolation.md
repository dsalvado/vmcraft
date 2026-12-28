# Resource isolation

Every VM is either **Regular** or **Isolated**.

- **Regular** (the default) shares processors and memory with other VMs and this
  computer's programs, as most VMs do.
- **Isolated** gives the VM cores and memory of its own while it runs, so busy
  neighbours can't slow it. Use it for a VM whose timing matters: a build server, a
  test runner, audio or games.

Isolation is a preset over single settings, and you can see and change each one. It
works on Linux hosts only.

## Choosing it

- **When you make the VM**: in the New VM wizard's Custom setup, the **Resource
  Isolation** page comes after Memory. Its two cards say what each choice gains and
  costs, and what this computer can give an isolated VM. Typical always makes a Regular
  VM.
- **Later**: shut the VM down and open **VM › Settings › Options › Resource
  isolation**.

A VM made Isolated starts on its [own NAT](networks.md#when-new-vms-get-their-own-nat), so
other VMs can't reach it over the network. Making an existing VM Isolated doesn't change
its network: choose **NAT** under **Connected to** in Settings for the same.

The VM page's **Isolation** line shows which one a VM is.

## What an isolated VM gets

| Setting | What it does |
| --- | --- |
| **Dedicated cores** | Each of its processors runs on a core of its own while it runs. |
| **A core for QEMU's own work** | Devices and disks don't take its processors' time. |
| **Memory near its cores** | Its memory is on the memory node of its cores, on computers with more than one. |
| **Huge pages** | Its memory is in large pages set aside at each start: fewer translation misses, and the memory is the VM's alone while it runs. |
| **Cache and memory bandwidth** | A share of the processor's cache and memory bandwidth in proportion to its cores, on processors that support it. |

Settings that apply to every VM, Regular or Isolated, are also on this page:

- **CPU weight**: against other VMs on the same cores. A VM at 200 gets twice the time
  of a VM at 100 when both are busy. Empty means 100.
- **CPU limit (%)**: the most CPU time the VM uses, in percent of one host CPU (250 is
  two and a half). Empty means no limit.
- **Disk limits**: operations and MiB a second, so one VM can't starve storage the
  others share. Set them on the command line with `vmcraft-cli vm set-disk-limits`.

### What it costs

- The cores an isolated VM holds are not available to other isolated VMs while it runs.
  vmcraft keeps track of them and refuses to start a VM whose cores are taken, with the
  reason.
- Huge pages are set aside from this computer's memory at each start and given back when
  the VM stops. How much memory VMs may set aside is an administrator's choice: **Memory
  VMs may set aside** on this page, or **Edit › Preferences**. Changing it asks for an
  administrator's password.

## When this computer lacks a feature

Not every computer has every feature. Cache shares need a processor that supports them,
and a laptop with four cores can't give eight dedicated ones. When a setting can never
be given here, vmcraft says so and offers **Partially isolated**: the VM is isolated in
every way this computer allows, and the page lists what was left out and why.

Run `vmcraft-cli host isolation` to see what this computer offers.

## Keeping this computer's programs off the VMs' cores

By default, this computer's own programs may still run on a core an isolated VM holds.
**Edit › Preferences** has **Keep this computer's programs off the cores isolated VMs
hold**, which is off by default. Turned on, your services and sessions keep to the
other cores while isolated VMs run. Each isolated VM then runs in a systemd scope of its
own. Changing it asks for an administrator's password.

## Network cards with virtual functions (SR-IOV)

An adapter on a bridged network can use a virtual function of the host's network card,
bypassing this computer's network stack, where the card supports SR-IOV. An
administrator turns virtual functions on with `vmcraft-cli host sr-iov-enable`, and each
VM adapter asks for one with `vmcraft-cli vm set-sr-iov`. Without a free virtual
function, the adapter uses its bridged network as usual.

## Moving an isolated VM

The VM's file records what it asks for, never this computer's core numbers. On another
computer, an isolated VM takes the cores that are free there. To bring an isolated VM in
as Regular, its isolated settings kept for later, run `vmcraft-cli vm move-in` with
`--as-regular`.
