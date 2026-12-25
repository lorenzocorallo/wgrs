# Backups

Open the **+** menu and choose **Back up all tunnels…**. You get one file with all tunnels. On the other computer,
choose **Import…** in the same menu, or drop the file on the window.

- **With a passphrase** the file is encrypted. Without the passphrase nobody can open it, and neither can you.
- **Without one** it contains your private keys in plain text. Treat it like a password.

To export only some tunnels, select them and choose **Export…** in the **⋯** menu.

**Connect at boot** is a setting of the computer, so it is not part of the file.

## Without wgrs

A backup is an ordinary zip file with one `NAME.conf` for each tunnel. The official WireGuard apps for Android, iOS,
macOS and Windows can import it, and wgrs can import theirs. An encrypted one can be opened with
[age](https://age-encryption.org):

```sh
age -d tunnels.zip.age > tunnels.zip
```
