#![allow(dead_code)]
use std::ffi::{c_void, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) const WIN_TOKEN_REEXEC_ARG: &str = "__dq-sandbox-wintoken";

type Handle = *mut c_void;
type Bool = i32;
type Dword = u32;

const TOKEN_ASSIGN_PRIMARY: Dword = 0x0001;
const TOKEN_DUPLICATE: Dword = 0x0002;
const TOKEN_QUERY: Dword = 0x0008;
const TOKEN_ADJUST_DEFAULT: Dword = 0x0080;
const TOKEN_ADJUST_SESSIONID: Dword = 0x0100;
const DISABLE_MAX_PRIVILEGE: Dword = 0x0001;
const STARTF_USESTDHANDLES: Dword = 0x0100;
const STD_INPUT_HANDLE: Dword = (-10i32) as Dword;
const STD_OUTPUT_HANDLE: Dword = (-11i32) as Dword;
const STD_ERROR_HANDLE: Dword = (-12i32) as Dword;
const CREATE_SUSPENDED: Dword = 0x00000004;
const INFINITE: Dword = 0xFFFFFFFF;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: Dword = 0x00002000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

#[repr(C)]
struct StartupInfoW {
    cb: Dword,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: Dword,
    dw_y: Dword,
    dw_x_size: Dword,
    dw_y_size: Dword,
    dw_x_count_chars: Dword,
    dw_y_count_chars: Dword,
    dw_fill_attribute: Dword,
    dw_flags: Dword,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: Handle,
    h_std_output: Handle,
    h_std_error: Handle,
}

#[repr(C)]
struct ProcessInformation {
    h_process: Handle,
    h_thread: Handle,
    dw_process_id: Dword,
    dw_thread_id: Dword,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: Dword,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: Dword,
    affinity: usize,
    priority_class: Dword,
    scheduling_class: Dword,
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn CloseHandle(handle: Handle) -> Bool;
    fn GetStdHandle(std_handle: Dword) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: Dword) -> Dword;
    fn GetExitCodeProcess(process: Handle, exit_code: *mut Dword) -> Bool;
    fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(
        job: Handle,
        info_class: i32,
        info: *mut c_void,
        length: Dword,
    ) -> Bool;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
    fn ResumeThread(thread: Handle) -> Dword;
    fn GetLastError() -> Dword;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: Handle, access: Dword, token: *mut Handle) -> Bool;
    fn CreateRestrictedToken(
        existing_token: Handle,
        flags: Dword,
        disable_sid_count: Dword,
        sids_to_disable: *const c_void,
        delete_privilege_count: Dword,
        privileges_to_delete: *const c_void,
        restricted_sid_count: Dword,
        sids_to_restrict: *const c_void,
        new_token: *mut Handle,
    ) -> Bool;
    fn CreateProcessAsUserW(
        token: Handle,
        application_name: *const u16,
        command_line: *mut u16,
        process_attributes: *mut c_void,
        thread_attributes: *mut c_void,
        inherit_handles: Bool,
        creation_flags: Dword,
        environment: *mut c_void,
        current_directory: *const u16,
        startup_info: *mut StartupInfoW,
        process_information: *mut ProcessInformation,
    ) -> Bool;
}

const COREUTILS_APPLETS: &[&str] = &[
    "arch",
    "b2sum",
    "base32",
    "base64",
    "basename",
    "basenc",
    "cat",
    "cksum",
    "comm",
    "cp",
    "csplit",
    "cut",
    "date",
    "df",
    "dirname",
    "du",
    "echo",
    "env",
    "expr",
    "factor",
    "false",
    "find",
    "fmt",
    "fold",
    "grep",
    "head",
    "hostname",
    "join",
    "link",
    "ln",
    "ls",
    "md5sum",
    "mkdir",
    "mktemp",
    "mv",
    "nl",
    "nproc",
    "numfmt",
    "od",
    "paste",
    "pathchk",
    "pr",
    "printenv",
    "printf",
    "ptx",
    "pwd",
    "readlink",
    "realpath",
    "rm",
    "rmdir",
    "seq",
    "sha1sum",
    "sha224sum",
    "sha256sum",
    "sha384sum",
    "sha512sum",
    "shuf",
    "sleep",
    "sort",
    "split",
    "stat",
    "sum",
    "tac",
    "tail",
    "tee",
    "test",
    "touch",
    "tr",
    "true",
    "truncate",
    "tsort",
    "unexpand",
    "uniq",
    "unlink",
    "uptime",
    "wc",
    "xargs",
    "yes",
    "coreutils-manager",
];

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn file_exists(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| !metadata.is_dir())
        .unwrap_or(false)
}

fn env_os(name: &str) -> Option<String> {
    std::env::var_os(name)
        .map(|value| value.to_string_lossy().into_owned())
        .filter(|value| !value.is_empty())
}

fn home_dir() -> Option<PathBuf> {
    env_os("USERPROFILE")
        .or_else(|| env_os("HOME"))
        .map(PathBuf::from)
}

fn current_exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
}

fn git_bash_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut add = |parts: &[&str]| {
        let mut path = PathBuf::new();
        for part in parts {
            if part.is_empty() {
                return;
            }
            path.push(part);
        }
        if !path.as_os_str().is_empty() {
            out.push(path);
        }
    };
    if let Some(pf) = env_os("ProgramFiles") {
        add(&[&pf, "Git", "bin", "bash.exe"]);
        add(&[&pf, "Git", "usr", "bin", "bash.exe"]);
    }
    if let Some(pf86) = env_os("ProgramFiles(x86)") {
        add(&[&pf86, "Git", "bin", "bash.exe"]);
        add(&[&pf86, "Git", "usr", "bin", "bash.exe"]);
    }
    if let Some(local) = env_os("LOCALAPPDATA") {
        add(&[&local, "Programs", "Git", "bin", "bash.exe"]);
        add(&[&local, "Programs", "Git", "usr", "bin", "bash.exe"]);
    }
    if let Some(home) = home_dir() {
        let home = home.to_string_lossy().into_owned();
        add(&[&home, "scoop", "apps", "git", "current", "bin", "bash.exe"]);
        add(&[
            &home, "scoop", "apps", "git", "current", "usr", "bin", "bash.exe",
        ]);
    }
    out
}

fn find_git_bash() -> String {
    git_bash_candidates()
        .into_iter()
        .find(|path| file_exists(path))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn coreutils_candidate_bins() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut add = |path: PathBuf| {
        if !path.as_os_str().is_empty() && !out.contains(&path) {
            out.push(path);
        }
    };
    if let Some(value) = env_os("WORK_COREUTILS_BIN") {
        add(PathBuf::from(value));
    }
    if let Some(home) = home_dir() {
        add(home
            .join(".danmo-work")
            .join("bin")
            .join("coreutils")
            .join("bin"));
    }
    if let Some(pf) = env_os("ProgramFiles") {
        add(PathBuf::from(pf).join("coreutils").join("bin"));
    }
    if let Some(local) = env_os("LOCALAPPDATA") {
        add(PathBuf::from(local)
            .join("Programs")
            .join("coreutils")
            .join("bin"));
    }
    if let Some(dir) = current_exe_dir() {
        add(dir.join("coreutils").join("bin"));
        add(dir.join("resources").join("coreutils").join("bin"));
        add(dir
            .join("..")
            .join("resources")
            .join("coreutils")
            .join("bin"));
    }
    out
}

fn coreutils_candidate_exes() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut add = |path: PathBuf| {
        if !path.as_os_str().is_empty() && !out.contains(&path) {
            out.push(path);
        }
    };
    if let Some(value) = env_os("WORK_COREUTILS_EXE") {
        add(PathBuf::from(value));
    }
    if let Some(home) = home_dir() {
        add(home
            .join(".danmo-work")
            .join("bin")
            .join("coreutils")
            .join("coreutils.exe"));
    }
    if let Some(pf) = env_os("ProgramFiles") {
        add(PathBuf::from(pf).join("coreutils").join("coreutils.exe"));
    }
    if let Some(local) = env_os("LOCALAPPDATA") {
        add(PathBuf::from(local)
            .join("Programs")
            .join("coreutils")
            .join("coreutils.exe"));
    }
    if let Some(dir) = current_exe_dir() {
        add(dir.join("coreutils").join("coreutils.exe"));
        add(dir
            .join("resources")
            .join("coreutils")
            .join("coreutils.exe"));
        add(dir
            .join("..")
            .join("resources")
            .join("coreutils")
            .join("coreutils.exe"));
    }
    out
}

fn is_coreutils_bin_dir(dir: &Path) -> bool {
    if dir.as_os_str().is_empty() {
        return false;
    }
    file_exists(&dir.join("ls.exe")) || file_exists(&dir.join("cat.exe"))
}

fn prepare_coreutils_from_exe(exe_path: &Path) -> Result<PathBuf, String> {
    let home = home_dir().ok_or_else(|| "home directory unavailable".to_string())?;
    let dst_root = home.join(".danmo-work").join("bin").join("coreutils");
    let dst_exe = dst_root.join("coreutils.exe");
    let bin_dir = dst_root.join("bin");
    std::fs::create_dir_all(&bin_dir).map_err(|error| error.to_string())?;
    if exe_path != dst_exe {
        if let (Ok(source), Ok(destination)) =
            (std::fs::metadata(exe_path), std::fs::metadata(&dst_exe))
        {
            if source.len() != destination.len() {
                std::fs::copy(exe_path, &dst_exe).map_err(|error| error.to_string())?;
            }
        } else {
            std::fs::copy(exe_path, &dst_exe).map_err(|error| error.to_string())?;
        }
    }
    for applet in COREUTILS_APPLETS {
        let link = bin_dir.join(format!("{applet}.exe"));
        if file_exists(&link) {
            continue;
        }
        if std::fs::hard_link(&dst_exe, &link).is_err() {
            std::fs::copy(&dst_exe, &link).map_err(|error| error.to_string())?;
        }
    }
    Ok(bin_dir)
}

pub(crate) fn find_coreutils_bin() -> String {
    static COREUTILS_BIN: OnceLock<String> = OnceLock::new();
    COREUTILS_BIN
        .get_or_init(|| {
            for dir in coreutils_candidate_bins() {
                if is_coreutils_bin_dir(&dir) {
                    return dir.to_string_lossy().into_owned();
                }
            }
            if let Some(exe) = coreutils_candidate_exes()
                .into_iter()
                .find(|path| file_exists(path))
            {
                if let Ok(bin) = prepare_coreutils_from_exe(&exe) {
                    if is_coreutils_bin_dir(&bin) {
                        return bin.to_string_lossy().into_owned();
                    }
                }
            }
            String::new()
        })
        .clone()
}

pub(crate) fn resolve_shell(backend_wsl: bool) -> (String, String, String, String) {
    if backend_wsl {
        return (
            "wsl-bash".into(),
            "bash (WSL2)".into(),
            String::new(),
            String::new(),
        );
    }
    let bash = find_git_bash();
    let coreutils = find_coreutils_bin();
    if !coreutils.is_empty() {
        return (
            "cmd".into(),
            "cmd (Coreutils)".into(),
            String::new(),
            coreutils,
        );
    }
    if !bash.is_empty() {
        return (
            "git-bash".into(),
            "bash (Git for Windows)".into(),
            bash,
            String::new(),
        );
    }
    ("cmd".into(), "cmd".into(), String::new(), String::new())
}

fn prepend_path_value(current: &str, dir: &str) -> String {
    if dir.is_empty() {
        return current.to_string();
    }
    let mut parts: Vec<String> = current.split(';').map(|part| part.to_string()).collect();
    if parts.first().map(|first| first.eq_ignore_ascii_case(dir)) == Some(true) {
        return current.to_string();
    }
    parts.insert(0, dir.to_string());
    parts.join(";")
}

fn apply_coreutils_path_to_current_process(coreutils_bin: &str) {
    if coreutils_bin.is_empty() {
        return;
    }
    let current = env_os("PATH")
        .or_else(|| env_os("Path"))
        .unwrap_or_default();
    let next = prepend_path_value(&current, coreutils_bin);
    std::env::set_var("PATH", next);
}

pub(crate) fn prepend_coreutils_path_value(current: &str, coreutils_bin: &str) -> String {
    prepend_path_value(current, coreutils_bin)
}

pub(crate) fn token_available() -> bool {
    unsafe {
        let mut primary: Handle = std::ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut primary,
        ) == 0
        {
            return false;
        }
        let mut restricted: Handle = std::ptr::null_mut();
        let ok = CreateRestrictedToken(
            primary,
            DISABLE_MAX_PRIVILEGE,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted,
        );
        CloseHandle(primary);
        if ok == 0 {
            return false;
        }
        CloseHandle(restricted);
        true
    }
}

fn last_error_text() -> String {
    let code = unsafe { GetLastError() };
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

fn quote_windows_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".into();
    }
    let needs_quote = arg.chars().any(|ch| ch.is_whitespace() || ch == '"');
    if !needs_quote {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        if ch == '"' {
            out.push_str(&"\\".repeat(backslashes * 2 + 1));
            out.push('"');
            backslashes = 0;
            continue;
        }
        if backslashes > 0 {
            out.push_str(&"\\".repeat(backslashes));
            backslashes = 0;
        }
        out.push(ch);
    }
    if backslashes > 0 {
        out.push_str(&"\\".repeat(backslashes * 2));
    }
    out.push('"');
    out
}

fn cmd_exe_path() -> String {
    if let Some(comspec) = env_os("ComSpec") {
        if file_exists(Path::new(&comspec)) {
            return comspec;
        }
    }
    if let Some(system_root) = env_os("SystemRoot") {
        let path = PathBuf::from(system_root).join("System32").join("cmd.exe");
        if file_exists(&path) {
            return path.to_string_lossy().into_owned();
        }
    }
    "cmd.exe".into()
}

fn shell_command_line(kind: &str, path: &str, command: &str) -> (String, String, Vec<String>) {
    if kind == "git-bash" {
        let exe = if path.is_empty() {
            "bash.exe".to_string()
        } else {
            path.to_string()
        };
        let line = format!(
            "{} -lc {}",
            quote_windows_arg(&exe),
            quote_windows_arg(command)
        );
        (exe.clone(), line, vec!["-lc".into(), command.into()])
    } else {
        let exe = cmd_exe_path();
        let line = format!(
            "{} /c {}",
            quote_windows_arg(&exe),
            quote_windows_arg(command)
        );
        (exe, line, vec!["/c".into(), command.into()])
    }
}

fn run_host_fallback(exe: &str, args: &[String], workdir: &str) -> i32 {
    let mut process = std::process::Command::new(exe);
    process.args(args);
    process.current_dir(workdir);
    match process.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("sandbox: exec: {error}");
            1
        }
    }
}

fn run_win_token_blocking(workdir: &str, command: &str) -> i32 {
    let (kind, _label, path, coreutils_bin) = resolve_shell(false);
    if kind == "cmd" && !coreutils_bin.is_empty() {
        apply_coreutils_path_to_current_process(&coreutils_bin);
    }
    let (exe, cmdline, args) = shell_command_line(&kind, &path, command);
    let primary_flags = TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ASSIGN_PRIMARY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID;
    unsafe {
        let mut primary: Handle = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), primary_flags, &mut primary) == 0 {
            return run_host_fallback(&exe, &args, workdir);
        }
        let mut restricted: Handle = std::ptr::null_mut();
        let created = CreateRestrictedToken(
            primary,
            DISABLE_MAX_PRIVILEGE,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted,
        );
        CloseHandle(primary);
        if created == 0 {
            return run_host_fallback(&exe, &args, workdir);
        }

        let exe_wide = wide(&exe);
        let mut cmdline_wide = wide(&cmdline);
        let workdir_wide = wide(workdir);
        let startup = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as Dword,
            lp_reserved: std::ptr::null_mut(),
            lp_desktop: std::ptr::null_mut(),
            lp_title: std::ptr::null_mut(),
            dw_x: 0,
            dw_y: 0,
            dw_x_size: 0,
            dw_y_size: 0,
            dw_x_count_chars: 0,
            dw_y_count_chars: 0,
            dw_fill_attribute: 0,
            dw_flags: STARTF_USESTDHANDLES,
            w_show_window: 0,
            cb_reserved2: 0,
            lp_reserved2: std::ptr::null_mut(),
            h_std_input: GetStdHandle(STD_INPUT_HANDLE),
            h_std_output: GetStdHandle(STD_OUTPUT_HANDLE),
            h_std_error: GetStdHandle(STD_ERROR_HANDLE),
        };
        let mut startup = startup;
        let mut process_info: ProcessInformation = std::mem::zeroed();
        let started = CreateProcessAsUserW(
            restricted,
            exe_wide.as_ptr(),
            cmdline_wide.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            1,
            CREATE_SUSPENDED,
            std::ptr::null_mut(),
            workdir_wide.as_ptr(),
            &mut startup,
            &mut process_info,
        );
        if started == 0 {
            let error = last_error_text();
            CloseHandle(restricted);
            eprintln!("sandbox: win-token: {error}");
            return 1;
        }
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if !job.is_null() {
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &mut info as *mut JobObjectExtendedLimitInformation as *mut c_void,
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as Dword,
            ) != 0
            {
                let _ = AssignProcessToJobObject(job, process_info.h_process);
            }
        }
        ResumeThread(process_info.h_thread);
        WaitForSingleObject(process_info.h_process, INFINITE);
        let mut exit_code: Dword = 1;
        let _ = GetExitCodeProcess(process_info.h_process, &mut exit_code);
        CloseHandle(process_info.h_thread);
        CloseHandle(process_info.h_process);
        if !job.is_null() {
            CloseHandle(job);
        }
        CloseHandle(restricted);
        exit_code as i32
    }
}

pub(crate) fn maybe_reexec_wintoken() -> bool {
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.len() < 2 || args[1].to_str() != Some(WIN_TOKEN_REEXEC_ARG) {
        return false;
    }
    let dash = args.iter().position(|arg| arg == "--");
    let Some(dash) = dash else {
        eprintln!("sandbox: missing command after --");
        std::process::exit(2);
    };
    if dash + 2 >= args.len() {
        eprintln!("sandbox: missing command after --");
        std::process::exit(2);
    }
    let workdir = args[dash + 1].to_string_lossy().into_owned();
    let command = args[dash + 2].to_string_lossy().into_owned();
    let code = run_win_token_blocking(&workdir, &command);
    std::process::exit(code);
}

pub(crate) fn to_wsl_path(windows_path: &str) -> String {
    let output = std::process::Command::new("wsl")
        .args(["wslpath", "-a", windows_path])
        .output();
    if let Ok(output) = output {
        if output.status.success() {
            return String::from_utf8_lossy(&output.stdout).trim().to_string();
        }
    }
    let path = windows_path.replace('\\', "/");
    if path.len() >= 2 && path.as_bytes()[1] == b':' {
        let drive = (path.as_bytes()[0] as char).to_ascii_lowercase();
        return format!("/mnt/{drive}{}", &path[2..]);
    }
    path
}

pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}
