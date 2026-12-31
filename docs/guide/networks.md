# Networks

Each network adapter of a VM connects to one network. You choose it in **VM › Settings
› Hardware ›** the adapter's page, under **Connected to**. The adapter can also be left
**Not connected**.

## The kinds of network

| Kind | The VM reaches | This computer reaches the VM | Needs the network helper |
| --- | --- | --- | --- |
| **NAT** (the VM's own) | the outside world, through this computer | only through port forwards | no |
| **NAT network** (shared) | other VMs on it, this computer and the outside world | yes | yes |
| **Host-only network** | other VMs on it and this computer, nothing beyond | yes | yes |
| **Bridged network** | the physical network, as a computer of its own | no | yes |
| **Private network** | only the other VMs on it | no | no |

- **NAT** works without any setup: QEMU gives the VM a private address and shares this
  computer's connection. New VMs get it when there's no NAT network.
- New VMs go on the **NAT network** `shared-nat` when Set Up This Computer has made it,
  the network helper runs and no firewall stops it (see below). It's faster than the VM's own NAT, above all for what
  the VM sends, and this computer reaches the VM directly, with no port forward. Its
  VMs also reach each other. For port forwards, choose **This VM's own NAT** in the
  Custom wizard's Network page, or later in Settings.
- **NAT networks** and **host-only networks** are bridges that vmcraft's network helper
  makes on this computer. vmcraft hands out addresses on them itself (DHCP).
- **Bridged networks** put the VM on the same network as this computer, so it gets an
  address from your router. They use a wired (Ethernet) adapter: Wi-Fi adapters can't
  carry bridged VMs. Because of how Linux joins a VM to the adapter, this computer
  itself can't reach a bridged VM. Use a host-only network as well when you need both.
- **Private networks** connect VMs to each other only, for example to test a cluster
  with no way out.

## Firewalls and NAT networks

A firewall that drops forwarded traffic, such as ufw once it's turned on, stops VMs on
NAT networks from reaching outside this computer. vmcraft checks: Set Up This Computer
shows **Forwarding for NAT networks**, and new VMs keep their own NAT until it's open.
With ufw, this lets what comes in on vmcraft's bridges through:

```sh
sudo ufw route allow in on vmcb+
```

A VM's own NAT doesn't go through the firewall's forwarding, so it works either way.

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

Set Up This Computer makes two networks to start with: `host-only` and `shared-nat`.
You can change or delete them here like any other.

You don't have to leave the New VM wizard to make a bridged network. In a Custom VM,
choose **Bridged** on the Network page. If no bridged network exists yet, the page
lists this computer's adapters under **Bridge to**, with the one that has your
connection chosen. Adapters that can't carry bridged VMs, such as Wi-Fi, are listed
with the reason. **Finish** makes the network (named `bridged-<adapter>`), then the VM
on it.

The editor needs the system components. If they're missing, it offers **Install System
Components**.

## Port forwards

An adapter on the VM's own NAT can forward ports, so programs on this computer reach a
service in the guest. Open the adapter's page in Settings › Hardware. Under **Port
forwards**, give the **Port on this computer** and the **Port in the guest** (tick
**UDP** for UDP), then choose **Add Forward**.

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
