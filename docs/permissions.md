# Permissions

wgrs asks for a password only when it matters.

| | You are an administrator | You are not |
|---|---|---|
| Connect and disconnect | no password | no password |
| Add, change, export or delete tunnels | no password | administrator password |
| Store commands that run as root | password, every time | administrator password, every time |

This is for somebody who sits at the computer. Over SSH, every action needs a password, and the list of tunnels is
not shown, unless you [allow it](command-line.md#over-ssh). An administrator is whoever may use `sudo` or `su` on your distribution: members of `wheel` on Arch Linux
and Fedora, of `sudo` on Ubuntu and Debian.

## Commands that run as root

A tunnel can bring its own commands: `PreUp`, `PostUp`, `PreDown` and `PostDown`. WireGuard runs them as root, so
whoever can store one controls the computer. That is why wgrs asks every time such a command is added or changed. The
window shows the commands in full first, and the prompt repeats them.

**Refuse a password prompt from wgrs that you did not cause yourself.** Some desktops show only the beginning of the
text in the prompt.

## How it works

The window and the tray never have special rights. A small service, `wgrsd`, does what needs root. It starts when it is
needed, leaves after a minute, and asks the system (polkit) about every single request. Tunnels are ordinary files in
`/etc/wireguard`, run by the system's own `wg-quick@NAME.service`.
[ARCHITECTURE.md](ARCHITECTURE.md) has the details.

## Change the rules

Add polkit rules of your own for the actions `io.github.lorenzocorallo.wgrs.*`. This one also asks administrators
before they change tunnels:

```js
// /etc/polkit-1/rules.d/40-wgrs.rules
polkit.addRule(function (action) {
  if (action.id == "io.github.lorenzocorallo.wgrs.manage") return polkit.Result.AUTH_ADMIN_KEEP;
});
```
