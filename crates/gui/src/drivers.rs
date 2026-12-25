//! Loads only the graphics drivers that the window needs.
//!
//! The toolkit starts both Vulkan and OpenGL and then draws with one of them, on a machine with a GPU nearly
//! always Vulkan. The other driver stays in memory with everything it set up. The toolkit has no option for
//! this, but the loaders of both read variables, which have to be there when the process starts.

use std::{env, os::unix::process::CommandExt as _, process::Command};

/// With these, there is no OpenGL, and no Vulkan that draws on the CPU or on the GPU of a virtual machine's
/// host: OpenGL can be better than that, so then the toolkit has to see everything.
const ONLY_VULKAN: [(&str, &str); 2] = [
    ("__EGL_VENDOR_LIBRARY_FILENAMES", "/dev/null"),
    ("VK_LOADER_DRIVERS_DISABLE", "*lvp*,*virtio*,*gfxstream*"),
];
/// Is set after a start with only Vulkan failed. Users can set it if a driver has trouble.
const ALL: &str = "WGRS_ALL_DRIVERS";

/// Starts this program again with only Vulkan, unless the user chose the drivers.
pub fn only_vulkan() {
    if env::var_os(ALL).is_none() && ONLY_VULKAN.iter().all(|(name, _)| env::var_os(name).is_none()) {
        restart(|command| command.envs(ONLY_VULKAN));
    }
}

/// Starts this program again with all drivers if it has only Vulkan now.
pub fn all() {
    if ONLY_VULKAN.iter().all(|(name, value)| env::var_os(name).is_some_and(|now| now == *value)) {
        restart(|command| {
            ONLY_VULKAN.iter().fold(command, |command, (name, _)| command.env_remove(name)).env(ALL, "1")
        });
    }
}

/// Does not return if it works. If it does not, this process goes on as it is.
fn restart(change: impl FnOnce(&mut Command) -> &mut Command) {
    let mut arguments = env::args_os();
    if let (Ok(program), Some(name)) = (env::current_exe(), arguments.next()) {
        let _ = change(Command::new(program).arg0(name).args(arguments)).exec();
    }
}
