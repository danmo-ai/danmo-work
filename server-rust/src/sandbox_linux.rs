#![allow(dead_code)]
use libc::{c_char, c_int, c_long, c_ulong};
use std::ffi::{CStr, CString, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const REEXEC_ARG: &str = "__dq-sandbox-landlock";
const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;
const LANDLOCK_ACCESS_FS_READ: u64 = (1 << 0) | (1 << 2) | (1 << 3);
const LANDLOCK_ACCESS_FS_WRITE: u64 = (1 << 1)
    | (1 << 4)
    | (1 << 5)
    | (1 << 6)
    | (1 << 7)
    | (1 << 8)
    | (1 << 9)
    | (1 << 10)
    | (1 << 11)
    | (1 << 12)
    | (1 << 13)
    | (1 << 14);
const LANDLOCK_ACCESS_FS_ALL: u64 = LANDLOCK_ACCESS_FS_READ | LANDLOCK_ACCESS_FS_WRITE;
const LANDLOCK_ACCESS_FS_REFER: u64 = 1 << 13;
const LANDLOCK_ACCESS_FS_TRUNCATE: u64 = 1 << 14;

#[cfg(target_os = "linux")]
const SYS_LANDLOCK_CREATE_RULESET: c_long = libc::SYS_landlock_create_ruleset;
#[cfg(target_os = "linux")]
const SYS_LANDLOCK_ADD_RULE: c_long = libc::SYS_landlock_add_rule;
#[cfg(target_os = "linux")]
const SYS_LANDLOCK_RESTRICT_SELF: c_long = libc::SYS_landlock_restrict_self;
#[cfg(not(target_os = "linux"))]
const SYS_LANDLOCK_CREATE_RULESET: c_long = 444;
#[cfg(not(target_os = "linux"))]
const SYS_LANDLOCK_ADD_RULE: c_long = 445;
#[cfg(not(target_os = "linux"))]
const SYS_LANDLOCK_RESTRICT_SELF: c_long = 446;
#[cfg(not(target_os = "linux"))]
const PR_SET_NO_NEW_PRIVS: c_int = 38;

extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn prctl(option: c_int, arg2: c_ulong, arg3: c_ulong, arg4: c_ulong, arg5: c_ulong) -> c_int;
    fn execvp(file: *const c_char, argv: *const *const c_char) -> c_int;
    fn strerror(errnum: c_int) -> *mut c_char;
    fn close(fd: c_int) -> c_int;
}

unsafe fn syscall4(
    number: c_long,
    arg1: c_long,
    arg2: c_long,
    arg3: c_long,
    arg4: c_long,
) -> c_long {
    syscall(number, arg1, arg2, arg3, arg4)
}

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
}

#[repr(C)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

fn errno_text(errno: i32) -> String {
    let mut text = unsafe {
        let ptr = strerror(errno);
        if ptr.is_null() {
            format!("errno {errno}")
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    if let Some(first) = text.get_mut(0..1) {
        first.make_ascii_lowercase();
    }
    text
}

fn last_errno_text() -> String {
    errno_text(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
}

fn path_io_error(path: &str, error: std::io::Error) -> String {
    let raw = error.raw_os_error().unwrap_or(0);
    let reason = if raw != 0 {
        errno_text(raw)
    } else {
        error.to_string()
    };
    format!("open {path}: {reason}")
}

fn landlock_abi_version() -> Result<i32, String> {
    let result = unsafe {
        syscall4(
            SYS_LANDLOCK_CREATE_RULESET,
            0,
            0,
            LANDLOCK_CREATE_RULESET_VERSION as c_long,
            0,
        )
    };
    if result < 0 {
        Err(last_errno_text())
    } else {
        Ok(result as i32)
    }
}

pub(crate) fn landlock_available() -> bool {
    matches!(landlock_abi_version(), Ok(abi) if abi >= 1)
}

fn landlock_allow_path(ruleset: i32, path: &str, access: u64) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(path).map_err(|error| path_io_error(path, error))?;
    let attr = PathBeneathAttr {
        allowed_access: access,
        parent_fd: file.as_raw_fd(),
    };
    let result = unsafe {
        syscall4(
            SYS_LANDLOCK_ADD_RULE,
            ruleset as c_long,
            LANDLOCK_RULE_PATH_BENEATH as c_long,
            &attr as *const PathBeneathAttr as c_long,
            0,
        )
    };
    if result < 0 {
        return Err(format!("add_rule {path}: {}", last_errno_text()));
    }
    Ok(())
}

fn apply_landlock(workdir: &str, mode: &str) -> Result<(), String> {
    let abi = landlock_abi_version().map_err(|error| format!("ABI probe: {error}"))?;
    let mut handled = LANDLOCK_ACCESS_FS_ALL;
    if abi < 2 {
        handled &= !LANDLOCK_ACCESS_FS_REFER;
    }
    if abi < 3 {
        handled &= !LANDLOCK_ACCESS_FS_TRUNCATE;
    }
    let attr = RulesetAttr {
        handled_access_fs: handled,
    };
    let fd = unsafe {
        syscall4(
            SYS_LANDLOCK_CREATE_RULESET,
            &attr as *const RulesetAttr as c_long,
            std::mem::size_of::<RulesetAttr>() as c_long,
            0,
            0,
        )
    };
    if fd < 0 {
        return Err(format!("create ruleset: {}", last_errno_text()));
    }
    let ruleset = fd as i32;
    struct CloseFd(i32);
    impl Drop for CloseFd {
        fn drop(&mut self) {
            unsafe {
                close(self.0);
            }
        }
    }
    let _close = CloseFd(ruleset);

    landlock_allow_path(ruleset, "/", LANDLOCK_ACCESS_FS_READ & handled)?;
    for path in ["/tmp", "/var/tmp", "/dev/shm"] {
        if Path::new(path).is_dir() {
            let _ = landlock_allow_path(ruleset, path, handled);
        }
    }
    if mode != "read-only" {
        let write_paths = std::env::var("WORK_SB_WRITE_PATHS")
            .ok()
            .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
            .unwrap_or_else(|| vec![workdir.to_string()]);
        for path in write_paths {
            landlock_allow_path(ruleset, &path, handled)
                .map_err(|error| format!("writable path rule: {error}"))?;
        }
    }

    #[cfg(target_os = "linux")]
    let no_new_privs = libc::PR_SET_NO_NEW_PRIVS;
    #[cfg(not(target_os = "linux"))]
    let no_new_privs = PR_SET_NO_NEW_PRIVS;
    let prctl_result = unsafe { prctl(no_new_privs, 1, 0, 0, 0) };
    if prctl_result != 0 {
        return Err(format!("no_new_privs: {}", last_errno_text()));
    }
    let restrict = unsafe { syscall4(SYS_LANDLOCK_RESTRICT_SELF, ruleset as c_long, 0, 0, 0) };
    if restrict != 0 {
        return Err(format!("restrict_self: {}", last_errno_text()));
    }
    Ok(())
}

pub(crate) fn maybe_reexec() -> bool {
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.len() < 2 || args[1].to_str() != Some(REEXEC_ARG) {
        return false;
    }
    let Some(workdir) = std::env::var_os("WORK_SB_WORKDIR") else {
        eprintln!("sandbox: missing WORK_SB_WORKDIR");
        std::process::exit(2);
    };
    let workdir = workdir.to_string_lossy().into_owned();
    if workdir.is_empty() {
        eprintln!("sandbox: missing WORK_SB_WORKDIR");
        std::process::exit(2);
    }
    let mode = std::env::var("WORK_SB_MODE").unwrap_or_default();
    let dash = args.iter().position(|arg| arg == "--");
    let Some(dash) = dash else {
        eprintln!("sandbox: missing command after --");
        std::process::exit(2);
    };
    if dash + 1 >= args.len() {
        eprintln!("sandbox: missing command after --");
        std::process::exit(2);
    }
    if let Err(error) = apply_landlock(&workdir, &mode) {
        eprintln!("sandbox: landlock: {error}");
        std::process::exit(2);
    }
    let argv = &args[dash + 1..];
    let mut c_args = Vec::with_capacity(argv.len());
    for arg in argv {
        let Some(value) = CString::new(arg.as_bytes()).ok() else {
            eprintln!("sandbox: exec: invalid argument");
            std::process::exit(2);
        };
        c_args.push(value);
    }
    let mut ptrs: Vec<*const c_char> = c_args.iter().map(|arg| arg.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    unsafe {
        execvp(c_args[0].as_ptr(), ptrs.as_ptr());
    }
    eprintln!("sandbox: exec: {}", last_errno_text());
    std::process::exit(2);
}
