# Networks

Each network adapter of a VM connects to one network. You choose it in **VM › Settings
› Hardware ›** the adapter's page, under **Connected to**. The adapter can also be left
**Not connected**.

## The kinds of network

| Kind | The VM reaches | This computer reaches the VM | Needs the network helper |
| --- | --- | --- | --- |
| **NAT** (the VM's own, slower) | the outside world, through this computer | only through port forwards | no |
| **NAT network** (shared, fast) | other VMs on it, this computer and the outside world | yes | yes |
| **Host-only network** | other VMs on it and this computer, nothing beyond | yes | yes |
| **Bridged network** | the physical network, as a computer of its own | no | yes |
| **Private network** | only the other VMs on it | no | no |

- **New VMs join the shared network** that Set Up This Computer makes, a NAT network
  named `shared-nat`. Linux itself moves its traffic, which is many times faster than a
  VM's own NAT. Its VMs can reach each other; choose another network for a VM that
  shouldn't.
- **A VM's own NAT** needs no setup: QEMU gives the VM a private address and shares this
  computer's connection. It is slower, because QEMU handles every packet itself. See
  [when new VMs get it](#when-new-vms-get-their-own-nat).
- **NAT networks** and **host-only networks** are bridges that vmcraft's network helper
  makes on this computer. vmcraft hands out addresses on them itself (DHCP).
- **Bridged networks** put the VM on the same network as this computer, so it gets an
  address from your router. They use a wired (Ethernet) adapter: Wi-Fi adapters can't
  carry bridged VMs. Because of how Linux joins a VM to the adapter, this computer
  itself can't reach a bridged VM. Use a host-only network as well when you need both.
- **Private networks** connect VMs to each other only, for example to test a cluster
  with no way out.

## When new VMs get their own NAT

An **Isolated** VM starts on its own NAT, because VMs on the shared network can reach each
other. You can still pick the shared network for it, in the wizard or in Settings.

For other VMs, vmcraft checks the shared network each time it makes one, and gives the VM
its own NAT when the shared one wouldn't work:

- **It isn't set up yet.** Choose **Help › Check This Computer**, then **Fix with One
  Password…** (**Fast network for new VMs** in the list).
- **Another firewall drops its traffic.** Docker and ufw often do. Allow forwarding for
  the interfaces named `vmcb-*` in that firewall.
- **This computer is on a network with the same addresses**, or its DNS servers are ones
  a VM can't reach.

VMs you already have keep their network. To move one, shut it down and choose the shared
network under **Connected to**; its port forwards come along. A VPN that only allows
traffic from this computer's own programs may work with a VM's own NAT and not with the
shared network, which also carries IPv4 only.

When this computer moves to another network, running VMs learn its new DNS servers
within about five minutes, or as soon as they reconnect.

## The Virtual Network Editor

**Edit › Virtual Network Editor** lists this computer's networks and the VMs using each.

- **New network**: give it a name, pick its kind and choose **Create**.
- **Subnet**: leave it empty for a free `10.x.y.0/24`, or type your own. A private
  network has no subnet unless you give one, and its VMs set their own addresses.
- **Hand out addresses (DHCP)**: on by default.
- **Host adapter** (bridged networks): **Automatic** uses the adapter with the default
  route when the VM starts, or pick one.
- **Delete** removes a network no VM uses.

Changing networks for the whole computer asks for an administrator's password. The
first VM to use a host adapter for a bridged network asks once; after that, VMs connect
to it without a password. VMs on a network see a change the next time they start.

The editor needs the system components. If they're missing, it offers **Install System
Components**.

## Port forwards

An adapter on the VM's own NAT or on a NAT network can forward ports, so programs on this computer reach a
service in the guest. Open the adapter's page in Settings › Hardware. Under **Port
forwards**, give the **Port on this computer** and the **Port in the guest** (tick
**UDP** for UDP), then choose **Add Forward**.

On a NAT network, forwards work while the VM runs and need vmcraft's DHCP, or an address
the guest has used since, to find the VM.

Forwards listen on 127.0.0.1, so only this computer reaches them. The command line can
use another address: `vmcraft-cli vm forward-add`.

## The VM's address

The **Network** section of the VM page shows each adapter's addresses while the VM runs,
each with **Copy** (and **Copy ssh command** for a port forward). **Edit › Copy IP
Address** copies the address too. vmcraft finds addresses from the guest tools, from its
own DHCP, or from this computer's neighbour table. While an adapter has none yet, the
section says what it still needs, and looks again every few seconds.

## Connect Now

**Connect Now** (Ctrl+Shift+C) opens a terminal with SSH for Linux and BSD guests, and
Remote Desktop for Windows guests. It picks an address this computer can reach. For a VM
on its own NAT, it makes a port forward first. It then checks the guest answers.

- For VMs made from a catalog cloud image, your vmcraft SSH key is lent to `ssh` for a
  few minutes, through vmcraft's own SSH agent, not yours. The guest's host key is
  checked against the one vmcraft gave it, so you are never asked to trust it blindly.
- **VM › Power › Power On and Connect** starts the VM and connects as soon as the guest
  answers.
- In a terminal: `vmcraft-cli vm connect <bundle>` prints the command, and opens it with
  `--terminal`.

## Unplugging the cable

The console's device bar, along the bottom of the screen, shows each network adapter.
Click one and choose **Disconnect Cable** or **Connect Cable** while the VM runs; the
guest sees its link go down or up. Each start
plugs the cable in again, unless **Connect at power on** is off on the adapter's page.
