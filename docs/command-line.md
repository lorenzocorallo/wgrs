# Command line

`wgrs` without a command opens the window. With one, it works in terminals, in scripts, and for coding agents that have
to reach a computer on another network.

| | |
|---|---|
| `wgrs list` | shows the tunnels, and which networks each of them leads to |
| `wgrs up office` | connects one or more tunnels |
| `wgrs down office` | disconnects them |
| `wgrs run office ssh build.office.lan` | connects a tunnel while a command runs |

`wgrs run` cleans up: when the command ends, the tunnel is disconnected again. If it was connected before, or another
`wgrs run` of yours still uses it, it stays. The commands of other users do not count. The exit code is that of the
command, 125 if the tunnel does not connect, or 126 or 127 if the command does not start.

The commands need no password, and never ask for one. Tunnels that you hid in wgrs are not in the list.

## For coding agents

Put this into the instructions of your agent, such as `AGENTS.md` or `CLAUDE.md`:

```markdown
Some machines are only reachable through a WireGuard tunnel. `wgrs list --json` shows the tunnels and the networks
behind them. Run what needs one with `wgrs run NAME COMMAND…`, for example `wgrs run office ssh build.office.lan
uptime`. It connects the tunnel and disconnects it afterwards. Do not use `wgrs down`: somebody else may need the tunnel.
A tunnel with the network `0.0.0.0/0` or `::/0` sends all traffic of this computer through it, so ask before you use one.
```

In the output of `wgrs list --json`, `last_handshake` is the time of the last answer from the other side, in seconds
since 1970. If it is `null` for a connected tunnel, the server did not answer yet.

## SSH that connects by itself

With this in `~/.ssh/config`, every `ssh`, `git` or `rsync` to these hosts connects the tunnel, and the last one that
ends disconnects it. Nobody has to know about the tunnel, agents included. It needs `nc`, from the package
`openbsd-netcat` on Arch Linux, `netcat-openbsd` on Ubuntu and Debian, and `netcat` on Fedora.

```
Host *.office.lan
    ProxyCommand wgrs run office nc %h %p
```

## Over SSH

Whoever sits at the computer may connect tunnels, and so may the programs in that session. If you are logged in over
SSH, or an agent runs while nobody is logged in to the desktop, wgrs refuses. Connect the tunnel with
`sudo wgrs up office`, or allow it to your user for good:

```js
// /etc/polkit-1/rules.d/41-wgrs-control.rules
polkit.addRule(function (action, subject) {
  var allowed = ["io.github.lorenzocorallo.wgrs.status", "io.github.lorenzocorallo.wgrs.control"];
  if (subject.user == "YOUR_NAME" && allowed.indexOf(action.id) >= 0) return polkit.Result.YES;
});
```

This does not include reading or changing tunnels, see [Permissions](permissions.md).
